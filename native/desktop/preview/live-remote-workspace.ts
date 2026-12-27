// Isolated remote host workspace multiplexer over the main GPUI private pipe.
// Each open remote window gets its own LiveClient bound exclusively to hub.port(hostId)
// with a trusted hostPlatform derived from RemoteHub metadata, authorization aligned to
// src/remote-host/server.ts (forbiddenToDevices + REMOTE_HOST_ONLY_METHODS), generation
// fencing, and zero fallback to local host state or local disk.
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import { stderr } from 'node:process'
import type { HostMethod, HostParams, HostResult } from '@shared/agent-host'
import { createRedactor } from '@shared/log/redact'
import type { MarketKeysPatch, MarketKeyState } from '@shared/marketplace'
import { platformFamily, type Platform } from '@shared/platform'
import type { HostSettingsPart } from '@shared/remote/host-admin'
import type { SettingsPatch } from '@shared/settings'
import type { TerminalMethod, TerminalParams, TerminalResult } from '@shared/terminal-host'
import {
  ALLOWED_REMOTE_SERVICES,
  DESKTOP_LOCAL_SERVICES,
  isRemoteHostMethodAllowed,
  LiveClient,
  REMOTE_HOST_ONLY_METHODS,
  type RemoteMarketAdminAdapter,
} from './live-client'
import type { LiveResponse, ServiceName } from './live-protocol'
import type { RemoteEvent, RemoteHostRow, RemoteHub, RemoteTerminalPort } from './live-remote-hub'
import { LiveRemoteTunnelsService, type LiveRemoteTunnelsOptions } from './live-remote-tunnels'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export {
  ALLOWED_REMOTE_SERVICES,
  DESKTOP_LOCAL_SERVICES,
  isRemoteHostMethodAllowed,
  REMOTE_HOST_ONLY_METHODS,
  type RemoteMarketAdminAdapter,
}

export interface RemoteMarketAdminHub {
  marketAdminPort?(hostId: string): RemoteMarketAdminAdapter
  settingsPort?(hostId: string): {
    generation: number
    get(): Promise<HostSettingsPart>
    update(patch: SettingsPatch): Promise<HostSettingsPart>
  }
}

export function createRemoteMarketAdmin(
  hub: RemoteMarketAdminHub,
  hostId: string,
  isSlotOpen: () => boolean,
): RemoteMarketAdminAdapter | undefined {
  const direct = typeof hub.marketAdminPort === 'function' ? hub.marketAdminPort(hostId) : undefined
  if (direct) {
    return {
      getSettings: () =>
        isSlotOpen() ? direct.getSettings() : Promise.reject(new PreviewError('session_closed')),
      updateSettings: (patch: SettingsPatch) =>
        isSlotOpen()
          ? direct.updateSettings(patch)
          : Promise.reject(new PreviewError('session_closed')),
      setKeys: (patch: MarketKeysPatch) =>
        isSlotOpen() ? direct.setKeys(patch) : Promise.reject(new PreviewError('session_closed')),
    }
  }
  const settings = typeof hub.settingsPort === 'function' ? hub.settingsPort(hostId) : undefined
  if (!settings) return undefined
  return {
    getSettings: () =>
      isSlotOpen() ? settings.get() : Promise.reject(new PreviewError('session_closed')),
    updateSettings: (patch: SettingsPatch) =>
      isSlotOpen() ? settings.update(patch) : Promise.reject(new PreviewError('session_closed')),
    setKeys: (): Promise<MarketKeyState> =>
      Promise.reject(new PreviewError(isSlotOpen() ? 'operation_restricted' : 'session_closed')),
  }
}

const MAX_REQUEST_BYTES = 7 * 1024 * 1024
const MAX_ID_CHARS = 128
const MAX_LABEL_CHARS = 128
const MAX_SAFE_GENERATION = Number.MAX_SAFE_INTEGER
const DEFAULT_CLEANUP_TIMEOUT_MS = 5_000

const OPEN_KEYS: ReadonlySet<string> = new Set(['action', 'hostId', 'generation'])
const SEND_KEYS: ReadonlySet<string> = new Set(['action', 'workspaceId', 'generation', 'request'])
const CLOSE_KEYS: ReadonlySet<string> = new Set(['action', 'workspaceId', 'generation'])
const LOAD_KEYS: ReadonlySet<string> = new Set(['action', 'workspaceId', 'generation'])
const CLEANUP_UNWATCH_METHODS: ReadonlySet<HostMethod> = new Set<HostMethod>([
  'sessions.unwatch',
  'files.unwatch',
  'git.unwatch',
  'host.load.unwatch',
])
const TERMINAL_CLEANUP_METHODS: ReadonlySet<TerminalMethod> = new Set<TerminalMethod>([
  'terminals.detach',
])

const ALLOWED_REMOTE_OPS: ReadonlySet<string> = new Set([
  'visibility',
  'addproject',
  'checkagent',
  'open',
  'detach',
  'retry',
  'create',
  'prompt',
  'choose',
  'cancel',
  'page',
  'queue',
  'unqueue',
  'sendnow',
  'resume',
  'context',
  'requests',
  'threadmedia',
  'sideask',
  'sidestop',
  'sideunqueue',
  'sideclear',
  'service',
])

const RAW_PLATFORMS: ReadonlySet<Platform> = new Set<Platform>([
  'aix',
  'android',
  'cygwin',
  'darwin',
  'freebsd',
  'haiku',
  'linux',
  'netbsd',
  'openbsd',
  'sunos',
  'win32',
])

const redact = createRedactor()

export interface SafeRemoteHostMeta {
  id: string
  name: string
  platform: string
  version: string
  via?: string
}

export interface RemoteWorkspaceOptions {
  slotAppearance?: import('./live-market-slots').SlotAppearanceStore
  cleanupTimeoutMs?: number
  onCleanupError?: (code: SafeErrorCode) => void
  /** Optional shared cross-host client tunnels manager; created lazily when omitted. */
  tunnels?: LiveRemoteTunnelsService
  /** Optional overrides when lazily constructing an owned LiveRemoteTunnelsService. */
  tunnelsOptions?: LiveRemoteTunnelsOptions
}

function defaultReportCleanupError(code: SafeErrorCode): void {
  stderr.write(`Remote workspace cleanup failed (${code}).\n`)
}

type SlotState = 'open' | 'closing' | 'closed'

interface WorkspaceSlot {
  readonly workspaceId: string
  readonly hostId: string
  readonly generation: number
  readonly hostPlatform: Platform
  readonly client: LiveClient
  readonly fencedPort: HostRequester
  readonly terminalUnsubs: Set<() => void>
  hostMetaKey: string
  state: SlotState
  allowCleanupRpc: boolean
  shownSessions: boolean
  watchingLoad: boolean
  bootstrap?: Promise<void>
  cleanupTask?: Promise<SafeErrorCode | null>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isNonEmptyShowParams(params: unknown): boolean {
  return isRecord(params) && Array.isArray(params.sessionIds) && params.sessionIds.length > 0
}

function isClearShowParams(params: unknown): boolean {
  return (
    isRecord(params) &&
    Array.isArray(params.sessionIds) &&
    params.sessionIds.length === 0 &&
    params.focused === false
  )
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseIdentifier(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_ID_CHARS ||
    value.trim() !== value ||
    /[\s\p{Cc}\ud800-\udfff]/u.test(value) ||
    value.includes('*')
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseGeneration(value: unknown): number {
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value < 1 ||
    value > MAX_SAFE_GENERATION
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function sanitizeText(value: unknown, fallback = ''): string {
  if (typeof value !== 'string') return fallback
  const cleaned = value
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, ' ')
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/\s+/g, ' ')
    .trim()
  const redacted = redact(cleaned)
  const chars = Array.from(redacted)
  const bounded =
    chars.length <= MAX_LABEL_CHARS ? redacted : chars.slice(0, MAX_LABEL_CHARS).join('')
  return bounded || fallback
}

function sanitizeHostMeta(row: RemoteHostRow): SafeRemoteHostMeta {
  const via = row.via !== undefined ? sanitizeText(row.via) : ''
  return {
    id: row.id,
    name: sanitizeText(row.name, row.id),
    platform: sanitizeText(row.platform),
    version: sanitizeText(row.version),
    ...(via ? { via } : {}),
  }
}

export function resolveTrustedHostPlatform(rawPlatform: unknown): Platform {
  if (typeof rawPlatform !== 'string') throw new PreviewError('host_start_failed')
  const trimmed = rawPlatform.trim()
  if (!trimmed) throw new PreviewError('host_start_failed')
  const lower = trimmed.toLowerCase()
  if (RAW_PLATFORMS.has(lower as Platform)) return lower as Platform
  const family = platformFamily(trimmed)
  if (family === 'windows') return 'win32'
  if (family === 'apple') return 'darwin'
  if (family === 'android') return 'android'
  if (family === 'linux') return 'linux'
  if (lower.startsWith('win')) return 'win32'
  if (lower.includes('darwin') || lower.includes('mac')) return 'darwin'
  if (lower.includes('freebsd')) return 'freebsd'
  if (lower.includes('openbsd')) return 'openbsd'
  if (lower.includes('netbsd')) return 'netbsd'
  if (lower.includes('linux')) return 'linux'
  throw new PreviewError('host_start_failed')
}

function validateRemoteCommand(raw: unknown): string {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  if (raw.v !== 1) throw new PreviewError('unsupported_version')
  const op = raw.op
  if (typeof op !== 'string') throw new PreviewError('invalid_request')

  if (!ALLOWED_REMOTE_OPS.has(op)) {
    throw new PreviewError('unsupported_op')
  }
  if (op === 'service') {
    if (
      typeof raw.service !== 'string' ||
      !ALLOWED_REMOTE_SERVICES.has(raw.service as ServiceName)
    ) {
      throw new PreviewError('operation_restricted')
    }
  }

  let serialized: string
  try {
    serialized = JSON.stringify(raw)
  } catch {
    throw new PreviewError('invalid_request')
  }
  if (Buffer.byteLength(serialized, 'utf8') > MAX_REQUEST_BYTES) {
    throw new PreviewError('text_too_long')
  }
  return serialized
}

export class RemoteWorkspaceService {
  private readonly workspaces = new Map<string, WorkspaceSlot>()
  private readonly byHost = new Map<string, WorkspaceSlot>()
  private readonly closingSlotsByHost = new Map<string, Set<WorkspaceSlot>>()
  private readonly pendingCleanupByHost = new Map<string, Promise<void>>()
  private readonly lastGenerationByHost = new Map<string, number>()
  private readonly closingTasks = new Set<Promise<void>>()
  private readonly cleanupTimeoutMs: number
  private readonly reportCleanupError: (code: SafeErrorCode) => void
  private ownedTunnels?: LiveRemoteTunnelsService
  private hubUnsub?: () => void
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly hub: RemoteHub,
    private readonly options: RemoteWorkspaceOptions = {},
  ) {
    this.cleanupTimeoutMs =
      typeof options.cleanupTimeoutMs === 'number' &&
      Number.isFinite(options.cleanupTimeoutMs) &&
      options.cleanupTimeoutMs > 0
        ? options.cleanupTimeoutMs
        : DEFAULT_CLEANUP_TIMEOUT_MS
    this.reportCleanupError = options.onCleanupError ?? defaultReportCleanupError
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0 || !isRecord(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    switch (data.action) {
      case 'open':
        return this.handleOpen(data)
      case 'send':
        return this.handleSend(data)
      case 'close':
        return this.handleClose(data)
      case 'loadWatch':
        return this.handleLoadWatch(data)
      case 'loadUnwatch':
        return this.handleLoadUnwatch(data)
      case 'tunnels':
        return this.handleTunnels(data)
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private async handleOpen(data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, OPEN_KEYS)
    const hostId = parseIdentifier(data.hostId)
    const generation = parseGeneration(data.generation)

    const prevGeneration = this.lastGenerationByHost.get(hostId) ?? 0
    if (generation <= prevGeneration) {
      throw new PreviewError('conflict')
    }
    this.lastGenerationByHost.set(hostId, generation)

    try {
      await this.hub.start()
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'host_start_failed'))
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.lastGenerationByHost.get(hostId) !== generation) {
      throw new PreviewError('conflict')
    }

    const initialStatus = this.hub.client().statusOf(hostId)
    if (!initialStatus || initialStatus.connection.state !== 'online') {
      throw new PreviewError('not_found')
    }
    resolveTrustedHostPlatform(initialStatus.platform)

    const previous = this.byHost.get(hostId)
    if (previous) {
      const cleanupError = await this.teardownSlot(previous, null, false)
      if (cleanupError) this.reportCleanupError(cleanupError)
    }
    const pendingCleanup = this.pendingCleanupByHost.get(hostId)
    if (pendingCleanup) {
      await pendingCleanup
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.lastGenerationByHost.get(hostId) !== generation) {
      throw new PreviewError('conflict')
    }

    const hostStatus = this.hub.client().statusOf(hostId)
    const row = this.hub.list().find((item) => item.id === hostId)
    if (!hostStatus || hostStatus.connection.state !== 'online') {
      throw new PreviewError('not_found')
    }
    const hostPlatform = resolveTrustedHostPlatform(hostStatus.platform)

    // Acquire the remote host's exclusive host and terminal ports on the same online
    // connection. Never fall back to ctx.port or a local terminal service.
    let rawPort: HostRequester
    let rawTerminalPort: RemoteTerminalPort
    try {
      rawPort = this.hub.port(hostId)
      rawTerminalPort = this.hub.terminalPort(hostId)
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'host_start_failed'))
    }
    if (
      !rawTerminalPort ||
      typeof rawTerminalPort.request !== 'function' ||
      typeof rawTerminalPort.onEvent !== 'function' ||
      typeof rawTerminalPort.allowed !== 'function' ||
      typeof rawTerminalPort.onAllowedChange !== 'function'
    ) {
      throw new PreviewError('host_start_failed')
    }
    const workspaceId = randomUUID()
    const meta = sanitizeHostMeta(
      row ?? {
        id: hostStatus.id,
        name: hostStatus.name,
        platform: hostStatus.platform,
        online: true,
        state: hostStatus.connection.state,
        version: hostStatus.version,
      },
    )

    const terminalUnsubs = new Set<() => void>()
    const isSlotOpen = (): boolean =>
      !this.closed && slot.state === 'open' && this.workspaces.get(workspaceId) === slot

    const fencedPort: HostRequester = {
      request: <M extends HostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>> => {
        if (!isRemoteHostMethodAllowed(method, params)) {
          return Promise.reject(new PreviewError('operation_restricted'))
        }
        if (slot.state === 'open') {
          if (!isSlotOpen()) {
            return Promise.reject(new PreviewError('session_closed'))
          }
          if (method === 'sessions.show') {
            slot.shownSessions = isNonEmptyShowParams(params)
          } else if (method === 'host.load.watch') {
            slot.watchingLoad = true
          } else if (method === 'host.load.unwatch') {
            slot.watchingLoad = false
          }
          return rawPort.request(method, params)
        }
        if (
          slot.state === 'closing' &&
          slot.allowCleanupRpc &&
          (CLEANUP_UNWATCH_METHODS.has(method) ||
            (method === 'sessions.show' && isClearShowParams(params)))
        ) {
          if (method === 'host.load.unwatch') slot.watchingLoad = false
          return rawPort.request(method, params)
        }
        return Promise.reject(new PreviewError('session_closed'))
      },
    }

    const fencedTerminalPort: RemoteTerminalPort = {
      allowed: (): boolean => {
        if (slot.state === 'open') {
          return isSlotOpen() && rawTerminalPort.allowed()
        }
        if (slot.state === 'closing') {
          return slot.allowCleanupRpc && rawTerminalPort.allowed()
        }
        return false
      },
      request: <M extends TerminalMethod>(
        method: M,
        params: TerminalParams<M>,
      ): Promise<TerminalResult<M>> => {
        if (slot.state === 'open') {
          if (!isSlotOpen()) {
            return Promise.reject(new PreviewError('session_closed'))
          }
          if (!rawTerminalPort.allowed()) {
            return Promise.reject(new PreviewError('operation_restricted'))
          }
          return rawTerminalPort.request(method, params)
        }
        // Only detach is allowed on the original generation port during bounded cleanup;
        // teardown must never kill live remote processes or issue fresh terminal commands.
        if (
          slot.state === 'closing' &&
          slot.allowCleanupRpc &&
          TERMINAL_CLEANUP_METHODS.has(method) &&
          rawTerminalPort.allowed()
        ) {
          return rawTerminalPort.request(method, params)
        }
        return Promise.reject(new PreviewError('session_closed'))
      },
      onEvent: (listener) => {
        if (!isSlotOpen()) return () => {}
        const unsub = rawTerminalPort.onEvent((event) => {
          if (!isSlotOpen()) return
          listener(event)
        })
        const wrapped = (): void => {
          terminalUnsubs.delete(wrapped)
          unsub()
        }
        terminalUnsubs.add(wrapped)
        return wrapped
      },
      onAllowedChange: (listener) => {
        if (!isSlotOpen()) return () => {}
        const unsub = rawTerminalPort.onAllowedChange((allowed) => {
          if (!isSlotOpen()) return
          listener(allowed)
        })
        const wrapped = (): void => {
          terminalUnsubs.delete(wrapped)
          unsub()
        }
        terminalUnsubs.add(wrapped)
        return wrapped
      },
    }

    const emitFrame = (frame: LiveResponse): void => {
      if (!isSlotOpen()) return
      this.ctx.emit(0, {
        event: 'frame',
        workspaceId,
        generation,
        frame,
      })
    }

    let fencedRemoteAdmin: RemoteMarketAdminAdapter | undefined
    try {
      fencedRemoteAdmin = createRemoteMarketAdmin(
        this.hub as RemoteHub & RemoteMarketAdminHub,
        hostId,
        isSlotOpen,
      )
    } catch {
      fencedRemoteAdmin = undefined
    }

    const client = new LiveClient(
      fencedPort,
      emitFrame,
      undefined,
      hostPlatform,
      true,
      fencedTerminalPort,
      fencedRemoteAdmin,
      this.options.slotAppearance,
      {
        targetHostId: hostId,
        localPort: {
          request: (method, params) =>
            isSlotOpen()
              ? this.ctx.port.request(method, params)
              : Promise.reject(new PreviewError('session_closed')),
        },
      },
    )
    const slot: WorkspaceSlot = {
      workspaceId,
      hostId,
      generation,
      hostPlatform,
      client,
      fencedPort,
      terminalUnsubs,
      hostMetaKey: JSON.stringify(meta),
      state: 'open',
      allowCleanupRpc: false,
      shownSessions: false,
      watchingLoad: false,
    }

    this.workspaces.set(workspaceId, slot)
    this.byHost.set(hostId, slot)
    this.ensureSubscribed()

    slot.bootstrap = this.bootstrapSlot(slot)
    return {
      action: 'open',
      workspaceId,
      generation,
      host: meta,
    }
  }

  private async bootstrapSlot(slot: WorkspaceSlot): Promise<void> {
    try {
      await slot.client.start()
      if (this.closed || slot.state !== 'open' || this.workspaces.get(slot.workspaceId) !== slot)
        return
      await slot.client.loadAgents()
    } catch (error) {
      if (this.closed || slot.state !== 'open' || this.workspaces.get(slot.workspaceId) !== slot)
        return
      const reason = toSafeErrorCode(error, 'host_start_failed')
      const cleanupError = await this.teardownSlot(slot, { event: 'closed', reason }, false)
      if (cleanupError) this.reportCleanupError(cleanupError)
    }
  }

  private async handleSend(data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, SEND_KEYS)
    const workspaceId = parseIdentifier(data.workspaceId)
    const generation = parseGeneration(data.generation)

    const slot = this.workspaces.get(workspaceId)
    if (!slot || slot.state !== 'open' || slot.generation !== generation) {
      throw new PreviewError('session_closed')
    }
    const serialized = validateRemoteCommand(data.request)
    slot.client.processLine(serialized)
    return { action: 'send', ok: true }
  }

  private async handleClose(data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, CLOSE_KEYS)
    const workspaceId = parseIdentifier(data.workspaceId)
    const generation = parseGeneration(data.generation)

    const slot = this.workspaces.get(workspaceId)
    if (!slot || slot.generation !== generation) {
      return { action: 'close', closed: false }
    }
    const cleanupError = await this.teardownSlot(slot, null, false)
    if (cleanupError) {
      throw new PreviewError(cleanupError)
    }
    return { action: 'close', closed: true }
  }

  private async handleLoadWatch(data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, LOAD_KEYS)
    const workspaceId = parseIdentifier(data.workspaceId)
    const generation = parseGeneration(data.generation)

    const slot = this.workspaces.get(workspaceId)
    if (!slot || slot.state !== 'open' || slot.generation !== generation) {
      throw new PreviewError('session_closed')
    }
    try {
      const answer = await slot.fencedPort.request('host.load.watch', undefined)
      return { action: 'loadWatch', load: answer.load }
    } catch (error) {
      slot.watchingLoad = false
      throw error
    }
  }

  private async handleLoadUnwatch(data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, LOAD_KEYS)
    const workspaceId = parseIdentifier(data.workspaceId)
    const generation = parseGeneration(data.generation)

    const slot = this.workspaces.get(workspaceId)
    if (!slot || slot.state !== 'open' || slot.generation !== generation) {
      return { action: 'loadUnwatch', ok: false }
    }
    await slot.fencedPort.request('host.load.unwatch', undefined)
    return { action: 'loadUnwatch', ok: true }
  }

  private tunnelsService(): LiveRemoteTunnelsService {
    if (this.options.tunnels) return this.options.tunnels
    if (!this.ownedTunnels) {
      this.ownedTunnels = new LiveRemoteTunnelsService(this.hub, this.options.tunnelsOptions)
    }
    return this.ownedTunnels
  }

  private async handleTunnels(data: Record<string, unknown>): Promise<unknown> {
    if (Object.hasOwn(data, 'hostId')) {
      throw new PreviewError('unexpected_field')
    }
    const workspaceId = parseIdentifier(data.workspaceId)
    const generation = parseGeneration(data.generation)
    const slot = this.workspaces.get(workspaceId)
    if (!slot || slot.state !== 'open' || slot.generation !== generation) {
      throw new PreviewError('session_closed')
    }
    const hubGeneration =
      typeof this.hub.settingsGeneration === 'function'
        ? this.hub.settingsGeneration(slot.hostId)
        : generation
    if (hubGeneration === null) {
      throw new PreviewError('agent_unavailable')
    }
    const forwarded: Record<string, unknown> = {
      ...data,
      action: 'hostTunnels',
      hostId: slot.hostId,
      generation: hubGeneration,
    }
    delete forwarded.workspaceId
    const result = await this.tunnelsService().handle(forwarded)
    if (this.closed || slot.state !== 'open' || slot.generation !== generation) {
      throw new PreviewError('session_closed')
    }
    return result
  }

  private ensureSubscribed(): void {
    if (this.hubUnsub || this.closed) return
    this.hubUnsub = this.hub.subscribe((event) => this.onHubEvent(event))
  }

  private onHubEvent(event: RemoteEvent): void {
    if (this.closed) return
    switch (event.type) {
      case 'event': {
        const slot = this.byHost.get(event.hostId)
        if (!slot || slot.state !== 'open' || this.workspaces.get(slot.workspaceId) !== slot) return
        if (event.event.type === 'host.load') {
          this.ctx.emit(0, {
            event: 'hostLoad',
            workspaceId: slot.workspaceId,
            generation: slot.generation,
            load: event.event.load,
          })
        }
        slot.client.receive(event.event)
        return
      }
      case 'closed': {
        const closingSet = this.closingSlotsByHost.get(event.hostId)
        if (closingSet) {
          for (const closing of closingSet) {
            closing.allowCleanupRpc = false
          }
        }
        const slot = this.byHost.get(event.hostId)
        if (!slot || slot.state !== 'open') return
        void this.teardownSlot(slot, { event: 'closed', reason: 'host_disconnected' }, true)
        return
      }
      case 'resync': {
        const slot = this.byHost.get(event.hostId)
        if (!slot || slot.state !== 'open') return
        void this.teardownSlot(slot, { event: 'resync', reason: 'host_resync' }, false).then(
          (err) => {
            if (err) this.reportCleanupError(err)
          },
        )
        return
      }
      case 'changed': {
        if (this.byHost.size === 0) return
        const rows = this.hub.list()
        for (const slot of this.byHost.values()) {
          if (slot.state !== 'open') continue
          const row = rows.find((item) => item.id === slot.hostId)
          if (!row) continue
          const meta = sanitizeHostMeta(row)
          const key = JSON.stringify(meta)
          if (key === slot.hostMetaKey) continue
          slot.hostMetaKey = key
          this.ctx.emit(0, {
            event: 'host',
            workspaceId: slot.workspaceId,
            generation: slot.generation,
            host: meta,
          })
        }
        return
      }
      case 'pairing':
        return
    }
  }

  private teardownSlot(
    slot: WorkspaceSlot,
    notify: {
      event: 'closed' | 'resync'
      reason: SafeErrorCode | 'host_disconnected' | 'host_resync'
    } | null,
    disconnected: boolean,
  ): Promise<SafeErrorCode | null> {
    if (disconnected) {
      slot.allowCleanupRpc = false
    }
    if (slot.cleanupTask) return slot.cleanupTask

    // Fence ordinary requests and outputs synchronously BEFORE notifying or awaiting cleanup
    // so zero tail frames escape while still allowing bounded unwatch/clear-show RPCs on this
    // generation's original port when the remote host is still online.
    slot.state = 'closing'
    const hostOnline =
      !disconnected && this.hub.client().statusOf(slot.hostId)?.connection.state === 'online'
    slot.allowCleanupRpc = hostOnline
    for (const unsub of [...slot.terminalUnsubs]) {
      try {
        unsub()
      } catch {
        // Ignore cleanup listener errors while fencing teardown.
      }
    }
    slot.terminalUnsubs.clear()
    if (this.workspaces.get(slot.workspaceId) === slot) {
      this.workspaces.delete(slot.workspaceId)
    }
    if (this.byHost.get(slot.hostId) === slot) {
      this.byHost.delete(slot.hostId)
    }
    let closingSet = this.closingSlotsByHost.get(slot.hostId)
    if (!closingSet) {
      closingSet = new Set()
      this.closingSlotsByHost.set(slot.hostId, closingSet)
    }
    closingSet.add(slot)

    if (notify && !this.closed) {
      this.ctx.emit(0, {
        event: notify.event,
        workspaceId: slot.workspaceId,
        generation: slot.generation,
        reason: notify.reason,
      })
    }

    const runCleanup = async (): Promise<SafeErrorCode | null> => {
      const tasks: Array<Promise<unknown>> = [slot.client.close()]
      if (slot.shownSessions && slot.allowCleanupRpc) {
        tasks.push(
          slot.fencedPort.request('sessions.show', { sessionIds: [], focused: false }).then(() => {
            slot.shownSessions = false
          }),
        )
      }
      if (slot.watchingLoad && slot.allowCleanupRpc) {
        tasks.push(
          slot.fencedPort.request('host.load.unwatch', undefined).then(() => {
            slot.watchingLoad = false
          }),
        )
      }
      const results = await Promise.allSettled(tasks)
      if (!slot.allowCleanupRpc) return null
      const rejected = results.find(
        (result): result is PromiseRejectedResult => result.status === 'rejected',
      )
      return rejected ? toSafeErrorCode(rejected.reason, 'cleanup_failed') : null
    }

    const cleanupTask: Promise<SafeErrorCode | null> = (async () => {
      let timer: ReturnType<typeof setTimeout> | undefined
      const timeout = new Promise<SafeErrorCode | null>((resolve) => {
        timer = setTimeout(() => {
          resolve(slot.allowCleanupRpc ? 'cleanup_failed' : null)
        }, this.cleanupTimeoutMs)
      })
      try {
        return await Promise.race([runCleanup(), timeout])
      } finally {
        if (timer !== undefined) clearTimeout(timer)
        slot.allowCleanupRpc = false
        slot.state = 'closed'
        const tracked = this.closingSlotsByHost.get(slot.hostId)
        if (tracked) {
          tracked.delete(slot)
          if (tracked.size === 0) this.closingSlotsByHost.delete(slot.hostId)
        }
      }
    })()

    slot.cleanupTask = cleanupTask

    const prior = this.pendingCleanupByHost.get(slot.hostId)
    const hostBarrier: Promise<void> = (prior ? prior.then(() => cleanupTask) : cleanupTask)
      .then(
        () => undefined,
        () => undefined,
      )
      .finally(() => {
        if (this.pendingCleanupByHost.get(slot.hostId) === hostBarrier) {
          this.pendingCleanupByHost.delete(slot.hostId)
        }
        this.closingTasks.delete(hostBarrier)
      })
    this.pendingCleanupByHost.set(slot.hostId, hostBarrier)
    this.closingTasks.add(hostBarrier)

    return cleanupTask
  }

  async drain(): Promise<void> {
    const active = [...this.workspaces.values()]
    await Promise.allSettled([
      ...active.map((slot) => slot.bootstrap),
      ...active.map((slot) => slot.client.drain()),
      ...this.closingTasks,
    ])
  }

  async close(): Promise<void> {
    this.closed = true
    this.hubUnsub?.()
    this.hubUnsub = undefined
    this.ownedTunnels?.close()
    this.ownedTunnels = undefined
    const active = [...this.workspaces.values()]
    const results = await Promise.all(active.map((slot) => this.teardownSlot(slot, null, false)))
    await Promise.allSettled([...this.closingTasks])
    const firstError = results.find((code): code is SafeErrorCode => code !== null)
    if (firstError) {
      throw new PreviewError(firstError)
    }
  }
}
