// Local GPUI adapter for Kettu's mobile device host.
// Lazily spawns the isolated `device-worker.cjs` thread only on explicit local UI requests
// or trusted local `host:device-call` messages, never exposes network sockets or remote
// device ports, keeps stdout/stderr isolated, settles every AgentHost callId exact-once,
// and forwards shared broadcasts (`host:sessions-ended`) without swallowing them.

import { access } from 'node:fs/promises'
import path from 'node:path'
import { MessageChannel, Worker, type TransferListItem } from 'node:worker_threads'
import {
  DEVICE_CALL_TIMEOUT_MS,
  type DeviceCall,
  type DeviceCallAnswer,
  type DeviceCallErrorCode,
} from '@shared/device-agent'
import {
  DEVICE_METHODS,
  type DeviceEvent,
  type DeviceMethod,
  type DeviceParams,
  type DeviceResult,
} from '@shared/device-host'
import type {
  DeviceHostToMain,
  HostToMain,
  MainToDeviceHost,
  NodeRuntime,
} from '@shared/host-control'
import { isLocale, type Locale } from '@shared/locale'
import { createRedactor } from '@shared/log/redact'
import type { Platform } from '@shared/platform'
import {
  PortRequestError,
  type FromPort,
  type PortError,
  type PortErrorCode,
} from '@shared/port-rpc'
import { version } from '../../../package.json'
import type { AgentHost } from '../../../src/agent-host/host'
import { PreviewError } from './protocol'

export type DeviceCallHost = Pick<AgentHost, 'deviceResult' | 'deviceHandedBack'>

export interface LiveDeviceHostWorker {
  postMessage(message: unknown, transferList?: ReadonlyArray<TransferListItem>): void
  on(event: 'message', listener: (data: unknown) => void): unknown
  on(event: 'error', listener: (error: Error) => void): unknown
  on(event: 'exit', listener: (code: number) => void): unknown
  on(event: 'messageerror', listener: () => void): unknown
  terminate(): Promise<number>
  stdout?: { resume(): unknown } | null
  stderr?: { resume(): unknown } | null
}

export interface LiveDeviceHostPort {
  postMessage(message: unknown): void
  on(event: 'message', listener: (data: unknown) => void): unknown
  on(event: 'messageerror', listener: () => void): unknown
  on(event: 'close', listener: () => void): unknown
  close(): void
}

export interface LiveDeviceHostOptions {
  workerPath?: string
  resourcesPath?: string | null
  platform?: Platform
  appVersion?: string
  nodeRuntime?: NodeRuntime
  windowsVisible?: boolean
  startTimeoutMs?: number
  requestTimeoutMs?: number
  callTimeoutMs?: number
  shutdownTimeoutMs?: number
  checkWorkerExists?: (workerPath: string) => Promise<void>
  createWorker?: (workerPath: string) => LiveDeviceHostWorker
  createChannel?: () => { port1: LiveDeviceHostPort; port2: LiveDeviceHostPort }
}

const DEFAULT_START_TIMEOUT_MS = 15_000
const DEFAULT_REQUEST_TIMEOUT_MS = 90_000
const DEFAULT_SHUTDOWN_TIMEOUT_MS = 5_000
const MAX_QUEUED_CONTROL = 256
const MAX_PENDING_ENDED_SESSIONS = 512
const MAX_ID_CHARS = 256
const MAX_ERROR_MESSAGE_CHARS = 300

const ALL_DEVICE_METHODS: ReadonlySet<string> = new Set(DEVICE_METHODS)

const VALID_DEVICE_EVENT_TYPES: ReadonlySet<DeviceEvent['type']> = new Set([
  'devices.changed',
  'device.screen',
  'device.frame',
  'device.stream',
  'devices.restarted',
  'device.opened',
  'device.act',
])

const VALID_PORT_ERROR_CODES: ReadonlySet<PortErrorCode> = new Set([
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

const VALID_DEVICE_CALL_ERROR_CODES: ReadonlySet<DeviceCallErrorCode> = new Set([
  'invalid_params',
  'not_found',
  'busy',
  'not_open',
  'user_has_control',
  'stopped',
  'unavailable',
  'failed',
])

const MESSAGES = {
  en: {
    stopped: 'The device host stopped',
    silent: 'The device did not answer in time',
    unavailable: 'The device host is not running',
    invalidCall: 'Invalid device call.',
    failed: 'Device call failed.',
  },
  'zh-CN': {
    stopped: '设备后台进程已停止',
    silent: '设备没有及时响应',
    unavailable: '设备后台进程没有运行',
    invalidCall: '无效的设备调用。',
    failed: '设备调用失败。',
  },
} as const

type MessageKey = keyof (typeof MESSAGES)['en']

const redact = createRedactor()

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function isControlCode(code: number): boolean {
  return code <= 0x1f || code === 0x7f
}

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    if (isControlCode(value.charCodeAt(i))) return true
  }
  return false
}

function stripControlRuns(value: string): string {
  let out = ''
  let inRun = false
  for (let i = 0; i < value.length; i++) {
    if (isControlCode(value.charCodeAt(i))) {
      if (!inRun) {
        out += ' '
        inRun = true
      }
    } else {
      out += value[i]
      inRun = false
    }
  }
  return out.trim()
}

function isNonEmptyId(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_ID_CHARS &&
    !hasControlChar(value)
  )
}

function isValidProfilePath(profile: unknown): profile is string {
  return typeof profile === 'string' && profile.trim().length > 0 && !profile.includes('\0')
}

function normalizeTimeoutMs(value: number | undefined, fallback: number): number {
  if (typeof value === 'number' && Number.isFinite(value) && value > 0) {
    return Math.floor(value)
  }
  return fallback
}

function defaultBundleDir(): string {
  return typeof __dirname === 'string' && __dirname.length > 0 ? __dirname : process.cwd()
}

function isValidReclaimFrom(raw: unknown): boolean {
  if (raw === undefined) return true
  if (!isPlainObject(raw)) return false
  return isNonEmptyId(raw.sessionId) && (raw.reason === 'ended' || raw.reason === 'idle_virtual')
}

function isValidDeviceCall(raw: unknown): raw is DeviceCall {
  if (!isPlainObject(raw) || typeof raw.kind !== 'string') return false
  if (raw.kind === 'reclaim_ended') {
    return (
      Array.isArray(raw.sessionIds) &&
      raw.sessionIds.length > 0 &&
      raw.sessionIds.length <= MAX_PENDING_ENDED_SESSIONS &&
      raw.sessionIds.every(isNonEmptyId)
    )
  }
  if (!isNonEmptyId(raw.sessionId)) return false
  switch (raw.kind) {
    case 'list':
      return true
    case 'open':
      return (
        isNonEmptyId(raw.deviceId) &&
        typeof raw.agentName === 'string' &&
        raw.agentName.length <= MAX_ID_CHARS &&
        isValidReclaimFrom(raw.reclaimFrom)
      )
    case 'close':
      return isNonEmptyId(raw.deviceId) && typeof raw.shutdown === 'boolean'
    case 'action':
      return (
        isNonEmptyId(raw.deviceId) &&
        typeof raw.agentName === 'string' &&
        raw.agentName.length <= MAX_ID_CHARS &&
        isPlainObject(raw.action) &&
        typeof raw.action.type === 'string' &&
        raw.action.type.length > 0 &&
        (raw.projectPath === null ||
          (typeof raw.projectPath === 'string' && !raw.projectPath.includes('\0')))
      )
    default:
      return false
  }
}

function isValidDeviceEvent(raw: unknown): raw is DeviceEvent {
  return (
    isPlainObject(raw) &&
    typeof raw.type === 'string' &&
    VALID_DEVICE_EVENT_TYPES.has(raw.type as DeviceEvent['type'])
  )
}

function isValidDeviceCallAnswer(value: unknown): value is DeviceCallAnswer {
  if (!isPlainObject(value)) return false
  const hasResult = 'result' in value
  const hasError = 'error' in value
  if (hasResult === hasError) return false
  if (hasResult) {
    const result = value.result
    if (!isPlainObject(result) || typeof result.text !== 'string') return false
    if (result.image !== undefined && typeof result.image !== 'string') return false
    if (
      result.imageMimeType !== undefined &&
      result.imageMimeType !== 'image/jpeg' &&
      result.imageMimeType !== 'image/png'
    ) {
      return false
    }
    return true
  }
  if ('error' in value) {
    const error = value.error
    return (
      isPlainObject(error) &&
      typeof error.code === 'string' &&
      VALID_DEVICE_CALL_ERROR_CODES.has(error.code as DeviceCallErrorCode) &&
      typeof error.message === 'string'
    )
  }
  return false
}

function sanitizeSafePortErrorData(raw: unknown): Record<string, unknown> | undefined {
  if (!isPlainObject(raw)) return undefined
  const out: Record<string, unknown> = {}
  // Allow only non-identifying diagnostic metadata; never forward another session's ID.
  if (typeof raw.reason === 'string' && raw.reason.length > 0 && raw.reason.length <= 64) {
    out.reason = raw.reason
  }
  if (typeof raw.limit === 'number' && Number.isSafeInteger(raw.limit) && raw.limit >= 0) {
    out.limit = raw.limit
  }
  return Object.keys(out).length > 0 ? out : undefined
}

function callSafely(fn: () => void): void {
  try {
    fn()
  } catch {
    // Ignore disconnected host errors.
  }
}

interface PendingRpc {
  settleResolve(value: unknown): void
  settleReject(error: Error): void
}

interface PendingAgentCall {
  settle(answer: DeviceCallAnswer): void
}

interface WorkerSession {
  state: 'starting' | 'ready' | 'closed'
  locale: Locale
  worker: LiveDeviceHostWorker | null
  workerPort: LiveDeviceHostPort | null
  clientPort: LiveDeviceHostPort | null
  startTimer: ReturnType<typeof setTimeout> | null
  ready: Promise<WorkerSession>
  resolveReady: (session: WorkerSession) => void
  rejectReady: (error: Error) => void
  exited: boolean
  exitPromise: Promise<void>
  resolveExit: () => void
  queuedControl: MainToDeviceHost[]
  pendingRequests: Map<number, PendingRpc>
  activeCalls: Map<number, PendingAgentCall>
}

export class LiveDeviceHost {
  private readonly workerPath: string
  private readonly resourcesPath: string | null
  private readonly platform: Platform
  private readonly appVersion: string
  private readonly nodeRuntime: NodeRuntime
  private readonly startTimeoutMs: number
  private readonly requestTimeoutMs: number
  private readonly callTimeoutMs: number
  private readonly shutdownTimeoutMs: number
  private readonly checkWorkerExists: ((workerPath: string) => Promise<void>) | null
  private readonly createWorker: (workerPath: string) => LiveDeviceHostWorker
  private readonly createChannel: () => { port1: LiveDeviceHostPort; port2: LiveDeviceHostPort }

  private session: WorkerSession | null = null
  private host: DeviceCallHost | null = null
  private windowsVisible: boolean
  private hasEverBooted = false
  private readonly eventListeners = new Set<(event: DeviceEvent) => void>()
  private readonly pendingEndedSessionIds = new Set<string>()
  private readonly allPendingCalls = new Set<PendingAgentCall>()
  private nextRequestId = 1
  private nextWireCallId = 1
  private closed = false
  private closePromise: Promise<void> | null = null

  constructor(
    private readonly profile: string,
    private readonly locale: () => Locale,
    options: LiveDeviceHostOptions = {},
  ) {
    const bundleDir = defaultBundleDir()
    this.workerPath = options.workerPath ?? path.join(bundleDir, 'device-worker.cjs')
    this.resourcesPath = options.resourcesPath !== undefined ? options.resourcesPath : bundleDir
    this.platform = options.platform ?? (process.platform as Platform)
    this.appVersion = options.appVersion ?? version
    this.nodeRuntime = options.nodeRuntime ?? { command: process.execPath, env: {} }
    this.windowsVisible = options.windowsVisible !== false
    this.startTimeoutMs = normalizeTimeoutMs(options.startTimeoutMs, DEFAULT_START_TIMEOUT_MS)
    this.requestTimeoutMs = normalizeTimeoutMs(options.requestTimeoutMs, DEFAULT_REQUEST_TIMEOUT_MS)
    this.callTimeoutMs = normalizeTimeoutMs(options.callTimeoutMs, DEVICE_CALL_TIMEOUT_MS)
    this.shutdownTimeoutMs = normalizeTimeoutMs(
      options.shutdownTimeoutMs,
      DEFAULT_SHUTDOWN_TIMEOUT_MS,
    )
    this.checkWorkerExists =
      options.checkWorkerExists ?? (options.createWorker ? null : (file: string) => access(file))
    this.createWorker =
      options.createWorker ??
      ((file: string): LiveDeviceHostWorker => {
        const thread = new Worker(file, {
          stdout: true,
          stderr: true,
          execArgv: [],
        })
        thread.stdout?.resume()
        thread.stderr?.resume()
        return thread
      })
    this.createChannel =
      options.createChannel ??
      (() => {
        const { port1, port2 } = new MessageChannel()
        return { port1, port2 }
      })
  }

  onEvent(listener: (event: DeviceEvent) => void): () => void {
    if (this.closed) return () => undefined
    this.eventListeners.add(listener)
    return () => {
      this.eventListeners.delete(listener)
    }
  }

  setWindowsVisible(visible: boolean): void {
    const next = Boolean(visible)
    if (this.windowsVisible === next) return
    this.windowsVisible = next
    if (!this.closed && this.session) {
      this.forwardControlIfActive({
        type: 'device-host:windows-visible',
        visible: next,
      })
    }
  }

  async request<M extends DeviceMethod>(
    method: M,
    params: DeviceParams<M>,
  ): Promise<DeviceResult<M>> {
    if (this.closed) throw new PreviewError('session_closed')
    if (typeof method !== 'string' || !ALL_DEVICE_METHODS.has(method)) {
      throw new PreviewError('invalid_request')
    }
    if (params !== undefined && !isPlainObject(params)) {
      throw new PreviewError('invalid_request')
    }
    let clonedParams: unknown
    try {
      clonedParams = structuredClone(params ?? {})
    } catch {
      throw new PreviewError('invalid_request')
    }
    if (!isValidProfilePath(this.profile)) {
      throw new PreviewError('agent_unavailable')
    }

    const session = await this.ensureSession()
    if (this.closed) throw new PreviewError('session_closed')
    if (this.session !== session || session.state !== 'ready' || !session.clientPort) {
      throw new PreviewError('agent_unavailable')
    }
    this.syncLocale(session)

    const id = this.nextRequestId++
    return new Promise<DeviceResult<M>>((resolve, reject) => {
      let settled = false
      const timer = setTimeout(() => {
        pending.settleReject(
          new PortRequestError({
            code: 'timeout',
            message: this.text('silent'),
          }),
        )
      }, this.requestTimeoutMs)

      const pending: PendingRpc = {
        settleResolve: (value) => {
          if (settled) return
          settled = true
          clearTimeout(timer)
          session.pendingRequests.delete(id)
          resolve(value as DeviceResult<M>)
        },
        settleReject: (error) => {
          if (settled) return
          settled = true
          clearTimeout(timer)
          session.pendingRequests.delete(id)
          reject(error)
        },
      }
      session.pendingRequests.set(id, pending)
      try {
        session.clientPort!.postMessage({ type: 'request', id, method, params: clonedParams })
      } catch {
        pending.settleReject(new PreviewError('agent_unavailable'))
        this.teardownSession(session, new PreviewError('agent_unavailable'))
      }
    })
  }

  handle(host: DeviceCallHost, message: HostToMain): boolean {
    if (!isPlainObject(message) || typeof message.type !== 'string') return false
    if (!this.closed && host) this.host = host

    switch (message.type) {
      case 'host:device-call': {
        if (!Number.isSafeInteger(message.callId)) return true
        this.dispatchAgentCall(host, message.callId, message.call)
        return true
      }
      case 'host:device-turn-ended': {
        if (
          !this.closed &&
          this.session &&
          (message.sessionId === null || isNonEmptyId(message.sessionId))
        ) {
          this.forwardControlIfActive({
            type: 'device-host:turn-ended',
            sessionId: message.sessionId,
          })
        }
        return true
      }
      case 'host:sessions-ended': {
        // Shared broadcast: notify active worker if running, buffer when idle without spawning,
        // and never swallow so other services still observe ended sessions.
        if (!this.closed && Array.isArray(message.sessionIds)) {
          const sessionIds = message.sessionIds.filter(isNonEmptyId)
          if (sessionIds.length > 0) {
            if (this.session && this.session.state !== 'closed') {
              this.forwardControlIfActive({
                type: 'device-host:sessions-ended',
                sessionIds,
              })
            } else {
              for (const sessionId of sessionIds) {
                if (this.pendingEndedSessionIds.size >= MAX_PENDING_ENDED_SESSIONS) {
                  const oldest = this.pendingEndedSessionIds.values().next().value
                  if (oldest !== undefined) this.pendingEndedSessionIds.delete(oldest)
                }
                this.pendingEndedSessionIds.add(sessionId)
              }
            }
          }
        }
        return false
      }
      default:
        return false
    }
  }

  close(): Promise<void> {
    return (this.closePromise ??= this.closeOnce())
  }

  private safeLocale(): Locale {
    try {
      const value = this.locale()
      return isLocale(value) ? value : 'en'
    } catch {
      return 'en'
    }
  }

  private text(key: MessageKey): string {
    return MESSAGES[this.safeLocale()][key]
  }

  private sanitizePortError(raw: unknown): PortError {
    const code: PortErrorCode =
      isPlainObject(raw) &&
      typeof raw.code === 'string' &&
      VALID_PORT_ERROR_CODES.has(raw.code as PortErrorCode)
        ? (raw.code as PortErrorCode)
        : 'internal'
    if (code === 'internal') {
      return { code, message: this.text('failed') }
    }
    const rawMessage = isPlainObject(raw) && typeof raw.message === 'string' ? raw.message : ''
    const cleaned = stripControlRuns(redact(rawMessage))
    const message =
      cleaned.length > 0
        ? cleaned.slice(0, MAX_ERROR_MESSAGE_CHARS)
        : code === 'unavailable'
          ? this.text('unavailable')
          : this.text('failed')
    const data = isPlainObject(raw) ? sanitizeSafePortErrorData(raw.data) : undefined
    return data !== undefined ? { code, message, data } : { code, message }
  }

  private sanitizeCallAnswer(raw: DeviceCallAnswer): DeviceCallAnswer {
    if ('result' in raw) return raw
    const cleaned = stripControlRuns(redact(raw.error.message))
    const message =
      raw.error.code === 'failed'
        ? cleaned || this.text('failed')
        : cleaned || this.text('unavailable')
    const data = sanitizeSafePortErrorData(raw.error.data)
    return {
      error: {
        code: raw.error.code,
        message: message.slice(0, MAX_ERROR_MESSAGE_CHARS),
        ...(data !== undefined ? { data } : {}),
      },
    }
  }

  private syncLocale(session: WorkerSession): void {
    if (session.state !== 'ready' || !session.worker) return
    const current = this.safeLocale()
    if (current === session.locale) return
    session.locale = current
    try {
      session.worker.postMessage({ type: 'device-host:locale', locale: current })
    } catch {
      this.teardownSession(session, new PreviewError('agent_unavailable'))
    }
  }

  private forwardControlIfActive(message: MainToDeviceHost): void {
    const session = this.session
    if (!session || session.state === 'closed') return
    if (session.state === 'ready' && session.worker) {
      try {
        session.worker.postMessage(message)
      } catch {
        this.teardownSession(session, new PreviewError('agent_unavailable'))
      }
      return
    }
    if (session.state === 'starting') {
      if (session.queuedControl.length >= MAX_QUEUED_CONTROL) session.queuedControl.shift()
      session.queuedControl.push(message)
    }
  }

  private dispatchAgentCall(host: DeviceCallHost, callId: number, rawCall: unknown): void {
    let settled = false
    let timer: ReturnType<typeof setTimeout> | null = null
    let boundSession: WorkerSession | null = null
    let wireCallId: number | null = null

    const entry: PendingAgentCall = {
      settle: (answer) => {
        if (settled) return
        settled = true
        if (timer) {
          clearTimeout(timer)
          timer = null
        }
        this.allPendingCalls.delete(entry)
        if (boundSession && wireCallId !== null) {
          boundSession.activeCalls.delete(wireCallId)
        }
        callSafely(() => host.deviceResult(callId, answer))
      },
    }
    this.allPendingCalls.add(entry)

    if (!isValidDeviceCall(rawCall)) {
      entry.settle({ error: { code: 'invalid_params', message: this.text('invalidCall') } })
      return
    }
    if (this.closed) {
      entry.settle({ error: { code: 'unavailable', message: this.text('stopped') } })
      return
    }
    if (!isValidProfilePath(this.profile)) {
      entry.settle({ error: { code: 'unavailable', message: this.text('unavailable') } })
      return
    }

    let clonedCall: DeviceCall
    try {
      clonedCall = structuredClone(rawCall)
    } catch {
      entry.settle({ error: { code: 'invalid_params', message: this.text('invalidCall') } })
      return
    }

    timer = setTimeout(() => {
      entry.settle({ error: { code: 'failed', message: this.text('silent') } })
    }, this.callTimeoutMs)

    void this.ensureSession().then(
      (session) => {
        if (settled) return
        if (
          this.closed ||
          this.session !== session ||
          session.state !== 'ready' ||
          !session.worker
        ) {
          entry.settle({ error: { code: 'unavailable', message: this.text('stopped') } })
          return
        }
        this.syncLocale(session)
        const id = this.nextWireCallId++
        boundSession = session
        wireCallId = id
        session.activeCalls.set(id, entry)
        try {
          session.worker.postMessage({ type: 'device-host:call', callId: id, call: clonedCall })
        } catch {
          entry.settle({ error: { code: 'unavailable', message: this.text('stopped') } })
          this.teardownSession(session, new PreviewError('agent_unavailable'))
        }
      },
      (error: unknown) => {
        const message =
          error instanceof PreviewError && error.code === 'startup_timeout'
            ? this.text('silent')
            : this.closed
              ? this.text('stopped')
              : this.text('unavailable')
        entry.settle({ error: { code: 'unavailable', message } })
      },
    )
  }

  private ensureSession(): Promise<WorkerSession> {
    if (this.closed) return Promise.reject(new PreviewError('session_closed'))
    if (this.session && this.session.state !== 'closed') return this.session.ready

    let resolveReady!: (session: WorkerSession) => void
    let rejectReady!: (error: Error) => void
    const ready = new Promise<WorkerSession>((resolve, reject) => {
      resolveReady = resolve
      rejectReady = reject
    })
    // Prevent unhandled rejection warnings if a caller aborts before awaiting `ready`.
    ready.catch(() => undefined)

    let resolveExit!: () => void
    const exitPromise = new Promise<void>((resolve) => {
      resolveExit = resolve
    })

    const session: WorkerSession = {
      state: 'starting',
      locale: this.safeLocale(),
      worker: null,
      workerPort: null,
      clientPort: null,
      startTimer: null,
      ready,
      resolveReady,
      rejectReady,
      exited: false,
      exitPromise,
      resolveExit,
      queuedControl: [],
      pendingRequests: new Map(),
      activeCalls: new Map(),
    }
    this.session = session

    session.startTimer = setTimeout(() => {
      this.teardownSession(session, new PreviewError('startup_timeout'))
    }, this.startTimeoutMs)

    void this.bootSession(session)
    return session.ready
  }

  private async bootSession(session: WorkerSession): Promise<void> {
    try {
      if (this.checkWorkerExists) {
        await this.checkWorkerExists(this.workerPath)
      }
      if (this.closed || this.session !== session || session.state !== 'starting') {
        this.teardownSession(
          session,
          new PreviewError(this.closed ? 'session_closed' : 'agent_unavailable'),
        )
        return
      }

      const worker = this.createWorker(this.workerPath)
      session.worker = worker
      worker.stdout?.resume()
      worker.stderr?.resume()

      const { port1, port2 } = this.createChannel()
      session.workerPort = port1
      session.clientPort = port2

      port2.on('message', (data: unknown) => this.handlePortMessage(session, data))
      port2.on('messageerror', () => {
        this.teardownSession(session, new PreviewError('agent_unavailable'))
      })
      port2.on('close', () => {
        if (session.state !== 'closed') {
          this.teardownSession(session, new PreviewError('agent_unavailable'))
        }
      })

      worker.on('message', (data: unknown) => this.handleWorkerMessage(session, data))
      worker.on('messageerror', () => {
        this.teardownSession(session, new PreviewError('agent_unavailable'))
      })
      worker.on('error', () => {
        this.teardownSession(session, new PreviewError('agent_unavailable'))
      })
      worker.on('exit', () => {
        session.exited = true
        session.resolveExit()
        if (session.state !== 'closed') {
          this.teardownSession(session, new PreviewError('agent_unavailable'))
        }
      })

      const endedSessionIds = [...this.pendingEndedSessionIds]
      this.pendingEndedSessionIds.clear()
      const initMessage: Extract<MainToDeviceHost, { type: 'device-host:init' }> = {
        type: 'device-host:init',
        platform: this.platform,
        appVersion: this.appVersion,
        locale: session.locale,
        nodeRuntime: this.nodeRuntime,
        dataDir: this.profile,
        resourcesPath: this.resourcesPath,
        allowDevices: false,
        windowsVisible: this.windowsVisible,
        ...(endedSessionIds.length > 0 ? { endedSessionIds } : {}),
      }
      worker.postMessage(initMessage)
    } catch {
      this.teardownSession(session, new PreviewError('agent_unavailable'))
    }
  }

  private handleWorkerMessage(session: WorkerSession, data: unknown): void {
    if (session.state === 'closed' || this.session !== session) return
    if (!isPlainObject(data) || typeof data.type !== 'string') return
    const message = data as DeviceHostToMain

    switch (message.type) {
      case 'device-host:ready': {
        if (session.state !== 'starting' || !session.worker || !session.workerPort) return
        if (session.startTimer) {
          clearTimeout(session.startTimer)
          session.startTimer = null
        }
        const workerPort = session.workerPort
        session.workerPort = null
        try {
          session.worker.postMessage({ type: 'device-host:connect', port: workerPort }, [
            workerPort as unknown as TransferListItem,
          ])
        } catch {
          try {
            workerPort.close()
          } catch {
            // Ignore close errors.
          }
          this.teardownSession(session, new PreviewError('agent_unavailable'))
          return
        }
        session.state = 'ready'
        const restarted = this.hasEverBooted
        this.hasEverBooted = true
        for (const queued of session.queuedControl.splice(0)) {
          try {
            session.worker.postMessage(queued)
          } catch {
            this.teardownSession(session, new PreviewError('agent_unavailable'))
            return
          }
        }
        session.resolveReady(session)
        if (restarted) {
          this.dispatchEvent({ type: 'devices.restarted' })
        }
        return
      }
      case 'device-host:answer': {
        if (!Number.isSafeInteger(message.callId)) return
        const pending = session.activeCalls.get(message.callId)
        if (!pending) return
        if (!isValidDeviceCallAnswer(message.answer)) {
          pending.settle({ error: { code: 'failed', message: this.text('failed') } })
          return
        }
        pending.settle(this.sanitizeCallAnswer(message.answer))
        return
      }
      case 'device-host:handed-back': {
        if (
          !this.closed &&
          this.host &&
          isNonEmptyId(message.sessionId) &&
          Number.isSafeInteger(message.durationMs) &&
          message.durationMs >= 0
        ) {
          const activeHost = this.host
          callSafely(() => activeHost.deviceHandedBack(message.sessionId, message.durationMs))
        }
        return
      }
      case 'device-host:stopped': {
        if (session.state === 'starting') {
          this.teardownSession(session, new PreviewError('agent_unavailable'))
        }
        return
      }
    }
  }

  private dispatchEvent(event: DeviceEvent): void {
    if (this.closed || this.eventListeners.size === 0) return
    for (const listener of [...this.eventListeners]) {
      callSafely(() => listener(event))
    }
  }

  private handlePortMessage(session: WorkerSession, data: unknown): void {
    if (session.state === 'closed' || this.session !== session) return
    if (!isPlainObject(data) || typeof data.type !== 'string') return
    const frame = data as FromPort<unknown>
    if (frame.type === 'event') {
      if (isValidDeviceEvent(frame.event)) {
        this.dispatchEvent(frame.event)
      }
      return
    }
    if (!Number.isSafeInteger(frame.id)) return
    const pending = session.pendingRequests.get(frame.id)
    if (!pending) return
    if (frame.type === 'response') {
      pending.settleResolve(frame.result)
      return
    }
    if (frame.type === 'error') {
      pending.settleReject(new PortRequestError(this.sanitizePortError(frame.error)))
    }
  }

  private teardownSession(session: WorkerSession, reason: Error, terminateWorker = true): void {
    const wasStarting = session.state === 'starting'
    if (session.state === 'closed') return
    session.state = 'closed'
    if (this.session === session) this.session = null
    if (session.startTimer) {
      clearTimeout(session.startTimer)
      session.startTimer = null
    }
    session.queuedControl.length = 0

    const clientPort = session.clientPort
    session.clientPort = null
    if (clientPort) {
      try {
        clientPort.close()
      } catch {
        // Ignore close errors.
      }
    }
    const workerPort = session.workerPort
    session.workerPort = null
    if (workerPort) {
      try {
        workerPort.close()
      } catch {
        // Ignore close errors.
      }
    }

    if (wasStarting) {
      session.rejectReady(reason)
    }

    for (const pending of [...session.pendingRequests.values()]) {
      pending.settleReject(reason)
    }
    session.pendingRequests.clear()

    const stoppedAnswer: DeviceCallAnswer = {
      error: { code: 'unavailable', message: this.text('stopped') },
    }
    for (const call of [...session.activeCalls.values()]) {
      call.settle(stoppedAnswer)
    }
    session.activeCalls.clear()

    if (terminateWorker && session.worker && !session.exited) {
      const worker = session.worker
      void worker.terminate().catch(() => undefined)
    } else if (!session.worker && !session.exited) {
      session.exited = true
      session.resolveExit()
    }
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.host = null
    this.eventListeners.clear()
    this.pendingEndedSessionIds.clear()

    const stoppedAnswer: DeviceCallAnswer = {
      error: { code: 'unavailable', message: this.text('stopped') },
    }
    for (const pending of [...this.allPendingCalls]) {
      pending.settle(stoppedAnswer)
    }
    this.allPendingCalls.clear()

    const session = this.session
    if (!session) return

    const worker = session.worker
    this.teardownSession(session, new PreviewError('session_closed'), false)

    if (!worker || session.exited) return

    try {
      worker.postMessage({ type: 'device-host:shutdown' } satisfies MainToDeviceHost)
    } catch {
      await worker.terminate().catch(() => undefined)
      return
    }

    let timer: ReturnType<typeof setTimeout> | null = null
    const timedOut = await Promise.race([
      session.exitPromise.then(() => false),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(true), this.shutdownTimeoutMs)
      }),
    ])
    if (timer) clearTimeout(timer)
    if (timedOut && !session.exited) {
      await worker.terminate().catch(() => undefined)
    }
  }
}
