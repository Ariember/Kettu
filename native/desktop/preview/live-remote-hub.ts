// Shared outbound remote-host hub for GPUI `--live` mode.
// Lazily loads the standard device identity and HostStore on explicit start(), runs a single
// outbound-only HostClient (direct link and SSH, never inbound remote control), and exposes
// generation-isolated, bounded HostRequester ports plus normalized RemoteEvent notifications.
import { Buffer } from 'node:buffer'
import { createHash } from 'node:crypto'
import { access, constants as fsConstants, lstat, mkdir, readFile } from 'node:fs/promises'
import { hostname } from 'node:os'
import { isAbsolute, join } from 'node:path'
import process from 'node:process'
import { clearTimeout, setTimeout } from 'node:timers'
import type { HostEvent, HostMethod, HostParams, HostResult } from '@shared/agent-host'
import type { HarnessId } from '@shared/agents'
import { isControlStep, type SurfaceControl } from '@shared/control'
import { writeLog } from '@shared/log/process-log'
import { platformName } from '@shared/platform'
import type { PortChannel } from '@shared/port-channel'
import { PortRequestError, type PortError, type PortErrorCode } from '@shared/port-rpc'
import { MAX_DEVICE_FIELD, normalizeDeviceName } from '@shared/remote/device'
import type { LaneTarget } from '@shared/remote/data-lane'
import type { MuxStream } from '@shared/remote/stream-mux'
import type { RunningWork } from '@shared/ipc'
import type { RemoteStatus } from '@shared/remote/status'
import type { RemoteMarketAdmin } from './live-market-servers'
import type { HostAdminParams, HostInfo, HostSettingsPart } from '@shared/remote/host-admin'
import type { HostInboxStatus } from '@shared/remote/inbox'
import type { DiscoveredLoopbackPort, UserForwardsStatus } from '@shared/remote/user-forwards'
import type { SettingsPatch } from '@shared/settings'
import type { UpdateConfirmationAction, UpdateStatus } from '@shared/updates'
import {
  hostDisplayName,
  HOSTS_FILE,
  isHostDisconnected,
  type HostPairingState,
  type HostStatus,
} from '@shared/remote/hosts'
import { importKeyPair } from '@shared/remote/noise'
import { selectStunServers, type PeerSystem, type RtcFactory } from '@shared/remote/p2p'
import {
  TERMINAL_FLOW,
  type TerminalEvent,
  type TerminalInfo,
  type TerminalMethod,
  type TerminalParams,
  type TerminalResult,
  type TerminalsApi,
} from '@shared/terminal-host'
import type { AgentId } from '@shared/thread'
import { version } from '../../../package.json'
import type { LogFn } from '../../../src/agent-host/storage'
import { privateFolder } from '../../../src/daemon/key'
import {
  loadDeviceKey,
  type IdentityCipher,
  type RemoteIdentity,
} from '../../../src/host-services/remote-identity'
import { nodeSystemReleaseForRun } from '../../../src/host-services/system-name'
import type { HostClient, HostClientOptions, RelayClient } from '../../../src/remote-host/client'
import type { OpenDataStreamOptions } from '../../../src/remote-host/data-lane'
import type { HostStore } from '../../../src/remote-host/hosts'
import { liveIdentityCipher } from './live-identity-cipher'
import { LiveRemoteRelay } from './live-remote-relay'
import type { HostsDesktopResume } from './live-sidecar'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export interface RemoteHostRow {
  id: string
  name: string
  platform: string
  online: boolean
  state: string
  version: string
  via?: string
}

export type RemoteEvent =
  | { type: 'changed' }
  | { type: 'pairing'; pairId: number; state: HostPairingState }
  | { type: 'event'; hostId: string; event: HostEvent }
  | { type: 'closed' | 'resync'; hostId: string }

export interface RemoteDataControlPort {
  readonly generation: number
  info(): Promise<HostInfo>
  settingsGet(): Promise<HostSettingsPart>
  settingsUpdate(patch: SettingsPatch): Promise<HostSettingsPart>
  forwardsStatus(): Promise<UserForwardsStatus>
  disconnectAllForwards(): Promise<UserForwardsStatus>
  listHostPorts(): Promise<DiscoveredLoopbackPort[]>
  inboxStatus(): Promise<HostInboxStatus>
}

export interface RemoteTerminalPort extends Pick<TerminalsApi, 'request' | 'onEvent'> {
  allowed(): boolean
  onAllowedChange(listener: (allowed: boolean) => void): () => void
}

/** Explicit identity storage state so UI callers can surface non-OS-encrypted or failed keys. */
export interface RemoteIdentityStatus {
  plainTextKey: boolean
  keyFailed: boolean
  degraded: boolean
}

/** Optional dependency overrides for isolated unit tests. */
export type RemoteHubDesktopResume = Pick<HostsDesktopResume, 'disconnected' | 'generation'>

export interface RemoteHubOptions {
  desktopResume?: RemoteHubDesktopResume
  cipher?: IdentityCipher
  loadKey?: (userDataPath: string, cipher: IdentityCipher) => Promise<RemoteIdentity>
  loadHosts?: (userDataPath: string, log: LogFn) => Promise<HostStore>
  loadPeers?: (log: LogFn) => Promise<RtcFactory | null>
  stunServers?: () => readonly string[]
  createRelay?: (client: () => HostClient | null, changed: () => void) => LiveRemoteRelay
  createClient?: (options: HostClientOptions) => HostClient
  hostName?: () => string
  relayPreference?: () => string
  platform?: () => Promise<string>
  version?: string
  maxInFlight?: number
  maxPreListenerQueue?: number
  requestTimeoutMs?: number
  onSubscriberError?: (code: SafeErrorCode) => void
  clientOptions?: Partial<
    Pick<
      HostClientOptions,
      'connect' | 'ssh' | 'timeoutMs' | 'sshTimeoutMs' | 'retryDelay' | 'networkCheckMs' | 'now'
    >
  >
}

const DEFAULT_MAX_IN_FLIGHT = 256
const DEFAULT_MAX_PRE_LISTENER_QUEUE = 64
const DEFAULT_REQUEST_TIMEOUT_MS = 60_000
const MAX_HOST_ID_CHARS = 128
const MAX_DISCONNECTED_HOSTS = 200
const RESUME_HOST_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/
const HUB_RESUME_KEYS: ReadonlySet<string> = new Set(['disconnected', 'generation'])
const FULL_HOSTS_RESUME_KEYS: ReadonlySet<string> = new Set([
  'revision',
  'shown',
  'disconnected',
  'generation',
])
const MAX_PORT_ERROR_MESSAGE_CHARS = 256
const MAX_TERMINAL_ID_CHARS = 128
const MAX_TERMINAL_DATA_CHARS = 256 * 1024
const MAX_TERMINAL_REPLAY_CHARS = TERMINAL_FLOW.replayBytes
const MAX_TERMINAL_PATH_CHARS = 1024
const MAX_TERMINAL_LABEL_CHARS = 512
const MAX_TERMINAL_SHORT_CHARS = 128
const MAX_TERMINAL_RESTARTED_IDS = 128
const HOSTS_SCHEMA_VERSION = 1
const DEVICE_KEY_FILE = ['remote', 'device-key.json'] as const
const LOG_SOURCE = 'remote-hub'

const ALLOWED_REMOTE_TERMINAL_METHODS: ReadonlySet<TerminalMethod> = new Set<TerminalMethod>([
  'terminals.list',
  'terminals.create',
  'terminals.attach',
  'terminals.detach',
  'terminals.input',
  'terminals.resize',
  'terminals.ack',
  'terminals.kill',
  'terminals.restart',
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

type RemoteHubLogCode =
  | 'remote_hosts_store_warning'
  | 'remote_hosts_store_error'
  | 'remote_hosts_store_incompatible'
  | 'remote_hosts_store_write_failed'
  | 'remote_client_warning'
  | 'remote_client_error'
  | 'remote_p2p_unavailable'
  | `remote_subscriber_failed:${SafeErrorCode}`

function logCode(level: 'warn' | 'error', code: RemoteHubLogCode): void {
  writeLog(level, LOG_SOURCE, code)
}

// Never forward free-form HostStore/HostClient messages (which may include paths, IPs, or host ids).
const hostStoreLog: LogFn = (level) => {
  if (level === 'warn') logCode('warn', 'remote_hosts_store_warning')
  else if (level === 'error') logCode('error', 'remote_hosts_store_error')
}

const hostClientLog: LogFn = (level) => {
  if (level === 'warn') logCode('warn', 'remote_client_warning')
  else if (level === 'error') logCode('error', 'remote_client_error')
}

const p2pLog: LogFn = (level) => {
  if (level === 'warn' || level === 'error') logCode('warn', 'remote_p2p_unavailable')
}

function defaultReportSubscriberError(code: SafeErrorCode): void {
  logCode('warn', `remote_subscriber_failed:${code}`)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (!isRecord(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function parseResumeNonNegativeInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseResumeHostIds(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length > MAX_DISCONNECTED_HOSTS) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of raw) {
    if (
      typeof item !== 'string' ||
      item.length === 0 ||
      item.length > MAX_HOST_ID_CHARS ||
      item.trim() !== item ||
      /\s/.test(item) ||
      /[\p{Cc}\ud800-\udfff]/u.test(item) ||
      item === '*' ||
      item.includes('*') ||
      item.toLowerCase() === 'all' ||
      !RESUME_HOST_ID_RE.test(item) ||
      seen.has(item)
    ) {
      throw new PreviewError('invalid_request')
    }
    seen.add(item)
    out.push(item)
  }
  return out
}

function parseRemoteHubDesktopResume(raw: unknown): RemoteHubDesktopResume {
  if (!isPlainRecord(raw)) throw new PreviewError('invalid_request')
  const keys = Object.keys(raw)
  const full = Object.hasOwn(raw, 'revision') || Object.hasOwn(raw, 'shown')
  const allowed = full ? FULL_HOSTS_RESUME_KEYS : HUB_RESUME_KEYS
  if (keys.length !== allowed.size) throw new PreviewError('invalid_request')
  for (const key of keys) {
    if (!allowed.has(key)) throw new PreviewError('invalid_request')
  }
  if (full) {
    const revision = parseResumeNonNegativeInt(raw.revision)
    const shown = parseResumeHostIds(raw.shown)
    if (revision === 0 && shown.length > 0) throw new PreviewError('invalid_request')
  }
  return {
    disconnected: parseResumeHostIds(raw.disconnected),
    generation: parseResumeNonNegativeInt(raw.generation),
  }
}

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code < 0x20 || code === 0x7f) return true
  }
  return false
}

function isSafeBoundedString(
  value: unknown,
  maxChars: number,
  allowEmpty = false,
): value is string {
  return (
    typeof value === 'string' &&
    (allowEmpty || value.length > 0) &&
    value.length <= maxChars &&
    !hasControlChar(value)
  )
}

function isSafeTextLine(value: unknown, maxChars: number): value is string {
  return typeof value === 'string' && value.length <= maxChars && !value.includes('\0')
}

function parseSurfaceControl(raw: unknown): SurfaceControl | null {
  if (!isRecord(raw) || typeof raw.kind !== 'string') return null
  switch (raw.kind) {
    case 'idle':
      return { kind: 'idle' }
    case 'agent':
      return typeof raw.acting === 'boolean' ? { kind: 'agent', acting: raw.acting } : null
    case 'you':
      return typeof raw.since === 'number' && Number.isFinite(raw.since) && raw.since >= 0
        ? { kind: 'you', since: raw.since }
        : null
    case 'asks': {
      if (!isRecord(raw.ask)) return null
      const { id, step, target, reason } = raw.ask
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || !isControlStep(step)) return null
      if (target !== null && !isSafeTextLine(target, 256)) return null
      if (!isSafeTextLine(reason, MAX_TERMINAL_LABEL_CHARS)) return null
      return { kind: 'asks', ask: { id, step, target, reason } }
    }
    default:
      return null
  }
}

function parseTerminalInfo(raw: unknown): TerminalInfo | null {
  if (!isRecord(raw)) return null
  if (!isSafeBoundedString(raw.id, MAX_TERMINAL_ID_CHARS)) return null
  if (!isSafeTextLine(raw.projectPath, MAX_TERMINAL_PATH_CHARS)) return null
  if (raw.sessionId !== null && !isSafeBoundedString(raw.sessionId, MAX_TERMINAL_SHORT_CHARS)) {
    return null
  }
  if (!isSafeBoundedString(raw.shell, MAX_TERMINAL_SHORT_CHARS, true)) return null
  if (!isSafeTextLine(raw.title, MAX_TERMINAL_LABEL_CHARS)) return null
  if (raw.name !== null && !isSafeBoundedString(raw.name, MAX_TERMINAL_SHORT_CHARS, true)) {
    return null
  }
  if (raw.namedBy !== null && raw.namedBy !== 'user' && raw.namedBy !== 'agent') return null
  if (typeof raw.busy !== 'boolean') return null
  if (
    raw.exitCode !== null &&
    (typeof raw.exitCode !== 'number' || !Number.isSafeInteger(raw.exitCode))
  ) {
    return null
  }
  if (typeof raw.createdAt !== 'number' || !Number.isFinite(raw.createdAt) || raw.createdAt < 0) {
    return null
  }
  let owner: TerminalInfo['owner'] = null
  if (raw.owner !== null) {
    if (!isRecord(raw.owner)) return null
    if (
      !isSafeBoundedString(raw.owner.agentId, 64) ||
      !isSafeBoundedString(raw.owner.sessionId, MAX_TERMINAL_SHORT_CHARS)
    ) {
      return null
    }
    if (raw.owner.fromReply !== undefined && raw.owner.fromReply !== true) return null
    owner = {
      agentId: raw.owner.agentId as AgentId,
      sessionId: raw.owner.sessionId,
      ...(raw.owner.fromReply === true ? { fromReply: true as const } : {}),
    }
  }
  if (typeof raw.agentAllowed !== 'boolean') return null
  if (raw.agentAsks !== undefined && raw.agentAsks !== true) return null
  const control = parseSurfaceControl(raw.control)
  if (!control) return null
  if (raw.waiting !== null && raw.waiting !== 'password') return null
  if (
    raw.localUrl !== undefined &&
    raw.localUrl !== null &&
    !isSafeBoundedString(raw.localUrl, MAX_TERMINAL_LABEL_CHARS)
  ) {
    return null
  }
  return {
    id: raw.id,
    projectPath: raw.projectPath,
    sessionId: raw.sessionId,
    shell: raw.shell,
    title: raw.title,
    name: raw.name,
    namedBy: raw.namedBy,
    busy: raw.busy,
    exitCode: raw.exitCode,
    createdAt: raw.createdAt,
    owner,
    agentAllowed: raw.agentAllowed,
    ...(raw.agentAsks === true ? { agentAsks: true as const } : {}),
    control,
    waiting: raw.waiting,
    ...(raw.localUrl !== undefined ? { localUrl: raw.localUrl } : {}),
  }
}

function parseTerminalEvent(raw: Record<string, unknown>): TerminalEvent | null {
  switch (raw.type) {
    case 'terminal.data':
      if (
        !isSafeBoundedString(raw.id, MAX_TERMINAL_ID_CHARS) ||
        typeof raw.data !== 'string' ||
        raw.data.length > MAX_TERMINAL_DATA_CHARS
      ) {
        return null
      }
      return { type: 'terminal.data', id: raw.id, data: raw.data }
    case 'terminal.replay':
      if (
        !isSafeBoundedString(raw.id, MAX_TERMINAL_ID_CHARS) ||
        typeof raw.replay !== 'string' ||
        raw.replay.length > MAX_TERMINAL_REPLAY_CHARS
      ) {
        return null
      }
      return { type: 'terminal.replay', id: raw.id, replay: raw.replay }
    case 'terminal.info': {
      const info = parseTerminalInfo(raw.info)
      return info ? { type: 'terminal.info', info } : null
    }
    case 'terminal.removed':
      if (!isSafeBoundedString(raw.id, MAX_TERMINAL_ID_CHARS)) return null
      return { type: 'terminal.removed', id: raw.id }
    default:
      return null
  }
}

function safeClone<T>(value: T): T {
  return structuredClone(value)
}

// Reject symlinks, junctions, and hardlinks under the profile so remote state stays scoped.
async function checkProfilePath(filePath: string, folder = false): Promise<void> {
  const info = await lstat(filePath).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    throw new PreviewError('host_start_failed')
  })
  if (info && (folder ? !info.isDirectory() : !info.isFile() || info.nlink !== 1)) {
    throw new PreviewError('operation_restricted')
  }
}

async function prepareRemoteFolder(profile: string): Promise<void> {
  if (typeof profile !== 'string' || !isAbsolute(profile) || profile.includes('\0')) {
    throw new PreviewError('operation_restricted')
  }
  const remoteDir = join(profile, 'remote')
  const keyFile = join(profile, ...DEVICE_KEY_FILE)
  const hostsFile = join(profile, ...HOSTS_FILE)
  await checkProfilePath(remoteDir, true)
  await checkProfilePath(keyFile)
  await checkProfilePath(`${keyFile}.tmp`)
  await checkProfilePath(hostsFile)
  await checkProfilePath(`${hostsFile}.tmp`)
  if (process.platform === 'win32') {
    await mkdir(remoteDir, { recursive: true })
  } else {
    await privateFolder(remoteDir)
  }
}

// Refuse incompatible (future-version) or unwritable hosts.json before HostStore.load(),
// because JsonFile otherwise degrades to a silent read-only empty store.
async function checkHostsStore(profile: string): Promise<void> {
  const remoteDir = join(profile, 'remote')
  const hostsFile = join(profile, ...HOSTS_FILE)
  try {
    await access(remoteDir, fsConstants.W_OK)
  } catch {
    logCode('error', 'remote_hosts_store_write_failed')
    throw new PreviewError('host_start_failed')
  }
  let text: string
  try {
    text = await readFile(hostsFile, 'utf8')
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return
    logCode('error', 'remote_hosts_store_write_failed')
    throw new PreviewError('host_start_failed')
  }
  try {
    await access(hostsFile, fsConstants.R_OK | fsConstants.W_OK)
  } catch {
    logCode('error', 'remote_hosts_store_write_failed')
    throw new PreviewError('host_start_failed')
  }
  let raw: unknown
  try {
    raw = JSON.parse(text)
  } catch {
    // Let HostStore.load's JsonFile backup-and-recover corrupt JSON as designed.
    return
  }
  if (
    isRecord(raw) &&
    typeof raw.version === 'number' &&
    Number.isInteger(raw.version) &&
    raw.version > HOSTS_SCHEMA_VERSION
  ) {
    logCode('warn', 'remote_hosts_store_incompatible')
    throw new PreviewError('host_start_failed')
  }
}

async function defaultPlatform(): Promise<string> {
  const release = await nodeSystemReleaseForRun()
  const formatted = platformName(release).slice(0, MAX_DEVICE_FIELD).trim()
  return formatted || platformName(process.platform) || process.platform
}

function viaOfStatus(host: HostStatus): string | undefined {
  if (host.connection.state !== 'online') return undefined
  if (host.ssh) return 'ssh'
  if ('peer' in host.connection) return 'p2p'
  if ('relay' in host.connection) return host.connection.own ? 'own-relay' : 'relay'
  return 'direct'
}

function toRemoteHostRow(host: HostStatus): RemoteHostRow {
  const via = viaOfStatus(host)
  return {
    id: host.id,
    name: hostDisplayName(host),
    platform: host.platform,
    online: host.connection.state === 'online',
    state: host.connection.state,
    version: host.version,
    ...(via !== undefined ? { via } : {}),
  }
}

function normalizePortError(raw: unknown): PortError {
  if (!isRecord(raw)) {
    return { code: 'internal', message: 'Remote host request failed.' }
  }
  const code: PortErrorCode =
    typeof raw.code === 'string' && PORT_ERROR_CODES.has(raw.code as PortErrorCode)
      ? (raw.code as PortErrorCode)
      : 'internal'
  const message =
    typeof raw.message === 'string' && raw.message.trim().length > 0
      ? raw.message.slice(0, MAX_PORT_ERROR_MESSAGE_CHARS)
      : 'Remote host request failed.'
  let data: unknown
  if (isRecord(raw.data) && raw.data.reason === 'already_answered') {
    data = { reason: 'already_answered' }
  }
  return data !== undefined ? { code, message, data } : { code, message }
}

interface PendingRpc {
  resolve: (value: unknown) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
  terminal: boolean
  send: boolean
}

interface QueuedFrame {
  id: number
  terminal: boolean
  frame: Record<string, unknown>
}

interface RemoteHostPortHooks {
  isActive(): boolean
  isOnline(): boolean
  isTerminalAllowed(): boolean
  onReady(): void
  onEvent(event: HostEvent): void
  onResync(): void
  onClosed(): void
  onSubscriberError(code: SafeErrorCode): void
}

/**
 * Single-generation PortChannel handed to HostClient.openMainPort and exposed to callers solely
 * through narrow HostRequester / RemoteTerminalPort facades. Never reused across reconnects or hosts.
 */
export class RemoteHostPort implements PortChannel, HostRequester {
  private listener: ((data: unknown) => void) | null = null
  private closeListener: (() => void) | null = null
  private readonly preListenerQueue: QueuedFrame[] = []
  private readonly pending = new Map<number, PendingRpc>()
  private readonly terminalEventListeners = new Set<(event: TerminalEvent) => void>()
  private readonly allowedListeners = new Set<(allowed: boolean) => void>()
  private nextRequestId = 1
  private closed = false
  private notifiedClosed = false
  private readyNotified = false
  private lastAllowed: boolean

  constructor(
    readonly hostId: string,
    readonly generation: number,
    private readonly maxInFlight: number,
    private readonly maxPreListenerQueue: number,
    private readonly requestTimeoutMs: number | (() => number),
    private readonly hooks: RemoteHostPortHooks,
  ) {
    // Avoid reading hooks.isActive() before openMainPort registers `port` in `this.ports`.
    this.lastAllowed = hooks.isOnline() && hooks.isTerminalAllowed()
  }

  get isClosed(): boolean {
    return this.closed
  }

  asRequester(): HostRequester {
    return {
      request: <M extends HostMethod>(method: M, params: HostParams<M>) =>
        this.request(method, params),
    }
  }

  // This capability is used only by the main window's Settings host selector.
  // A remote workspace never receives the admin requester or a method name.
  asSettingsPort() {
    type Update = HostAdminParams<'settings.update'>
    const request = (params?: Update): Promise<HostSettingsPart> => {
      if (this.closed || !this.hooks.isActive()) throw new PreviewError('session_closed')
      if (!this.hooks.isOnline()) throw new PreviewError('agent_unavailable')
      return this.enqueueRequest(
        params ? 'settings.update' : 'settings.get',
        params,
        false,
      ) as Promise<HostSettingsPart>
    }
    return {
      generation: this.generation,
      get: () => request(),
      update: (patch: SettingsPatch, expectedComputerApps?: Update['expectedComputerApps']) =>
        request(expectedComputerApps === undefined ? { patch } : { patch, expectedComputerApps }),
      setAgentBinary: (harnessId: HarnessId, path: string): Promise<HostSettingsPart> => {
        if (this.closed || !this.hooks.isActive()) throw new PreviewError('session_closed')
        if (!this.hooks.isOnline()) throw new PreviewError('agent_unavailable')
        return this.enqueueRequest(
          'settings.setAgentBinary',
          { harnessId, path },
          false,
        ) as Promise<HostSettingsPart>
      },
    }
  }

  asMarketAdminPort(): RemoteMarketAdmin {
    const settings = this.asSettingsPort()
    return {
      getSettings: settings.get,
      updateSettings: settings.update,
      setKeys: async (patch) => {
        if (this.closed || !this.hooks.isActive()) throw new PreviewError('session_closed')
        if (!this.hooks.isOnline()) throw new PreviewError('agent_unavailable')
        return this.enqueueRequest('marketplace.setKeys', { patch }, false) as ReturnType<
          RemoteMarketAdmin['setKeys']
        >
      },
    }
  }

  // Keep the host-admin scope finite. Never forward a method supplied by the view.
  asUpdatesPort() {
    const request = <T = UpdateStatus>(method: string, params?: unknown): Promise<T> => {
      if (this.closed || !this.hooks.isActive()) throw new PreviewError('session_closed')
      if (!this.hooks.isOnline()) throw new PreviewError('agent_unavailable')
      return this.enqueueRequest(method, params, false) as Promise<T>
    }
    return {
      generation: this.generation,
      info: () => request<HostInfo>('host.info'),
      runningWork: () => request<RunningWork>('updates.runningWork'),
      paired: async (deviceId: string) => {
        const status = await request<RemoteStatus>('remote.status')
        return (
          status.state === 'on' &&
          status.online.includes(deviceId) &&
          status.devices.some((device) => device.id === deviceId)
        )
      },
      status: () => request('updates.status'),
      check: () => request('updates.check'),
      download: () => request('updates.download'),
      restart: () => request('updates.restart'),
      cancel: () => request('updates.cancel'),
      confirm: (requestId: string, action: UpdateConfirmationAction) =>
        request('updates.confirm', { requestId, action }),
    }
  }

  // Keep the host-admin scope finite. Never forward a method supplied by the view.
  asDataControlPort(): RemoteDataControlPort {
    const request = <T>(method: string, params?: unknown): Promise<T> => {
      if (this.closed || !this.hooks.isActive()) throw new PreviewError('session_closed')
      if (!this.hooks.isOnline()) throw new PreviewError('agent_unavailable')
      return this.enqueueRequest(method, params, false) as Promise<T>
    }
    return {
      generation: this.generation,
      info: () => request<HostInfo>('host.info'),
      settingsGet: () => request<HostSettingsPart>('settings.get'),
      settingsUpdate: (patch: SettingsPatch) =>
        request<HostSettingsPart>('settings.update', { patch }),
      forwardsStatus: () => request<UserForwardsStatus>('forwards.status'),
      disconnectAllForwards: () => request<UserForwardsStatus>('forwards.disconnectAll'),
      listHostPorts: () => request<DiscoveredLoopbackPort[]>('forwards.listPorts'),
      inboxStatus: () => request<HostInboxStatus>('inbox.status'),
    }
  }

  readRemoteStatus(): Promise<RemoteStatus> {
    if (this.closed || !this.hooks.isActive()) {
      return Promise.reject(new PreviewError('session_closed'))
    }
    if (!this.hooks.isOnline()) {
      return Promise.reject(new PreviewError('agent_unavailable'))
    }
    return this.enqueueRequest('remote.status', undefined, false) as Promise<RemoteStatus>
  }

  asTerminalPort(): RemoteTerminalPort {
    return {
      request: <M extends TerminalMethod>(method: M, params: TerminalParams<M>) =>
        this.terminalRequest(method, params),
      onEvent: (listener: (event: TerminalEvent) => void) => this.onTerminalEvent(listener),
      allowed: () => this.isTerminalAllowedNow(),
      onAllowedChange: (listener: (allowed: boolean) => void) => this.onAllowedChange(listener),
    }
  }

  isTerminalAllowedNow(): boolean {
    return (
      !this.closed &&
      this.hooks.isActive() &&
      this.hooks.isOnline() &&
      this.hooks.isTerminalAllowed()
    )
  }

  syncAllowed(): void {
    const next = this.isTerminalAllowedNow()
    if (next === this.lastAllowed) return
    this.lastAllowed = next
    if (!next) {
      const reason: SafeErrorCode =
        this.closed || !this.hooks.isActive()
          ? 'session_closed'
          : !this.hooks.isOnline()
            ? 'agent_unavailable'
            : 'operation_restricted'
      this.rejectPendingTerminals(reason)
    }
    this.notifyAllowed(next)
  }

  request<M extends HostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>> {
    if (this.closed || !this.hooks.isActive()) {
      return Promise.reject(new PreviewError('session_closed'))
    }
    if (!this.hooks.isOnline()) {
      return Promise.reject(new PreviewError('agent_unavailable'))
    }
    if (typeof method !== 'string' || method.length === 0) {
      return Promise.reject(new PreviewError('invalid_request'))
    }
    // Ordinary remote HostRequester must never bypass RemoteTerminalPort's terminal whitelist.
    if (method.startsWith('terminals.')) {
      return Promise.reject(new PreviewError('operation_restricted'))
    }
    return this.enqueueRequest(method, params, false) as Promise<HostResult<M>>
  }

  terminalRequest<M extends TerminalMethod>(
    method: M,
    params: TerminalParams<M>,
  ): Promise<TerminalResult<M>> {
    if (this.closed || !this.hooks.isActive()) {
      return Promise.reject(new PreviewError('session_closed'))
    }
    if (!this.hooks.isOnline()) {
      return Promise.reject(new PreviewError('agent_unavailable'))
    }
    if (!this.hooks.isTerminalAllowed()) {
      return Promise.reject(new PreviewError('operation_restricted'))
    }
    if (typeof method !== 'string' || !ALLOWED_REMOTE_TERMINAL_METHODS.has(method)) {
      return Promise.reject(new PreviewError('operation_restricted'))
    }
    const rawParams: unknown = params
    if (!isRecord(rawParams)) {
      return Promise.reject(new PreviewError('invalid_request'))
    }
    if (
      method === 'terminals.create' &&
      (Object.hasOwn(rawParams, 'command') || 'command' in rawParams)
    ) {
      return Promise.reject(new PreviewError('operation_restricted'))
    }
    if (method === 'terminals.input') {
      if (
        !isSafeBoundedString(rawParams.id, MAX_TERMINAL_ID_CHARS) ||
        typeof rawParams.data !== 'string' ||
        Buffer.byteLength(rawParams.data, 'utf8') > TERMINAL_FLOW.maxInputBytes
      ) {
        return Promise.reject(new PreviewError('invalid_request'))
      }
    }
    return this.enqueueRequest(method, params, true) as Promise<TerminalResult<M>>
  }

  private enqueueRequest(method: string, params: unknown, terminal: boolean): Promise<unknown> {
    if (this.pending.size >= this.maxInFlight) {
      return Promise.reject(new PreviewError('session_busy'))
    }
    if (!this.listener && this.preListenerQueue.length >= this.maxPreListenerQueue) {
      return Promise.reject(new PreviewError('session_busy'))
    }
    const id = this.nextRequestId++
    if (!Number.isSafeInteger(id)) {
      return Promise.reject(new PreviewError('request_failed'))
    }
    let frame: Record<string, unknown>
    try {
      frame = safeClone({ type: 'request', id, method, params })
    } catch {
      return Promise.reject(new PreviewError('invalid_request'))
    }
    const send =
      method === 'sessions.create' || method === 'sessions.prompt' || method === 'sessions.queue'
    return new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(
        () => {
          const entry = this.pending.get(id)
          if (!entry) return
          this.pending.delete(id)
          this.dropPreListenerQueued(id)
          entry.reject(
            send
              ? new PortRequestError({ code: 'timeout', message: 'Remote send timed out.' })
              : new PreviewError('request_failed'),
          )
        },
        typeof this.requestTimeoutMs === 'function'
          ? this.requestTimeoutMs()
          : this.requestTimeoutMs,
      )
      this.pending.set(id, {
        resolve,
        reject,
        timer,
        terminal,
        send,
      })
      if (this.listener) {
        this.deliverToHost(this.listener, id, frame)
      } else {
        this.preListenerQueue.push({ id, terminal, frame })
      }
    })
  }

  private onTerminalEvent(listener: (event: TerminalEvent) => void): () => void {
    if (this.closed || !this.hooks.isActive()) return () => {}
    this.terminalEventListeners.add(listener)
    return () => {
      this.terminalEventListeners.delete(listener)
    }
  }

  private onAllowedChange(listener: (allowed: boolean) => void): () => void {
    if (this.closed || !this.hooks.isActive()) return () => {}
    this.allowedListeners.add(listener)
    return () => {
      this.allowedListeners.delete(listener)
    }
  }

  send(message: unknown): void {
    if (this.closed || !this.hooks.isActive() || !isRecord(message)) return
    const type = message.type
    if (type === 'response' || type === 'error') {
      const id = message.id
      if (typeof id !== 'number' || !Number.isSafeInteger(id)) return
      const entry = this.pending.get(id)
      if (!entry) return
      this.pending.delete(id)
      clearTimeout(entry.timer)
      if (type === 'response') {
        try {
          entry.resolve(safeClone(message.result))
        } catch {
          entry.reject(new PreviewError('request_failed'))
        }
      } else {
        entry.reject(new PortRequestError(normalizePortError(message.error)))
      }
      return
    }
    if (type === 'resync') {
      this.hooks.onResync()
      return
    }
    if (type === 'terminals.restarted') {
      this.handleTerminalsRestarted(message)
      return
    }
    if (type === 'event' && isRecord(message.event)) {
      const eventType = message.event.type
      if (typeof eventType !== 'string' || eventType.length === 0) return
      // Side browser is out of scope for GPUI; defensively ignore browser.call events.
      if (eventType === 'browser.call') return
      // Terminal events are isolated to RemoteTerminalPort.onEvent and never enter HostEvent.
      if (eventType.startsWith('terminal.')) {
        this.handleTerminalEvent(message.event)
        return
      }
      try {
        this.hooks.onEvent(safeClone(message.event) as HostEvent)
      } catch {
        // Ignore unclonable events rather than breaking the channel.
      }
    }
  }

  onMessage(listener: (data: unknown) => void): void {
    if (this.closed || !this.hooks.isActive()) return
    this.listener = listener
    const queued = this.preListenerQueue.splice(0)
    for (const item of queued) {
      if (this.closed || !this.hooks.isActive()) break
      const entry = this.pending.get(item.id)
      if (!entry) continue
      if (!this.hooks.isOnline()) {
        this.pending.delete(item.id)
        clearTimeout(entry.timer)
        entry.reject(new PreviewError('agent_unavailable'))
        continue
      }
      if (item.terminal && !this.hooks.isTerminalAllowed()) {
        this.pending.delete(item.id)
        clearTimeout(entry.timer)
        entry.reject(new PreviewError('operation_restricted'))
        continue
      }
      this.deliverToHost(listener, item.id, item.frame)
    }
    if (!this.readyNotified && !this.closed && this.hooks.isActive()) {
      this.readyNotified = true
      this.hooks.onReady()
    }
  }

  onClose(listener: () => void): void {
    if (this.closed) {
      try {
        listener()
      } catch {
        // Ignore close listener failures.
      }
      return
    }
    this.closeListener = listener
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.listener = null
    this.preListenerQueue.length = 0
    const pending = [...this.pending.values()]
    this.pending.clear()
    for (const entry of pending) {
      clearTimeout(entry.timer)
      entry.reject(
        entry.send
          ? new PortRequestError({
              code: 'host_offline',
              message: 'Remote send lost its connection.',
            })
          : new PreviewError('session_closed'),
      )
    }
    const wasAllowed = this.lastAllowed
    this.lastAllowed = false
    const allowedListeners = [...this.allowedListeners]
    this.allowedListeners.clear()
    this.terminalEventListeners.clear()
    if (wasAllowed) {
      for (const listener of allowedListeners) {
        try {
          listener(false)
        } catch (error) {
          this.hooks.onSubscriberError(toSafeErrorCode(error, 'request_failed'))
        }
      }
    }
    const closeListener = this.closeListener
    this.closeListener = null
    if (closeListener) {
      try {
        closeListener()
      } catch {
        // Ignore close listener failures.
      }
    }
    if (!this.notifiedClosed) {
      this.notifiedClosed = true
      this.hooks.onClosed()
    }
  }

  private handleTerminalEvent(raw: Record<string, unknown>): void {
    if (!this.isTerminalAllowedNow() || this.terminalEventListeners.size === 0) return
    const event = parseTerminalEvent(raw)
    if (!event) return
    this.emitTerminalEvent(event)
  }

  private handleTerminalsRestarted(raw: Record<string, unknown>): void {
    if (!this.isTerminalAllowedNow() || this.terminalEventListeners.size === 0) return
    if (!Array.isArray(raw.ids)) return
    const limit = Math.min(raw.ids.length, MAX_TERMINAL_RESTARTED_IDS)
    for (let i = 0; i < limit; i++) {
      const id = raw.ids[i]
      if (isSafeBoundedString(id, MAX_TERMINAL_ID_CHARS)) {
        this.emitTerminalEvent({ type: 'terminal.removed', id })
      }
    }
  }

  private emitTerminalEvent(event: TerminalEvent): void {
    for (const listener of [...this.terminalEventListeners]) {
      try {
        listener(safeClone(event))
      } catch (error) {
        this.hooks.onSubscriberError(toSafeErrorCode(error, 'request_failed'))
      }
    }
  }

  private notifyAllowed(allowed: boolean): void {
    for (const listener of [...this.allowedListeners]) {
      try {
        listener(allowed)
      } catch (error) {
        this.hooks.onSubscriberError(toSafeErrorCode(error, 'request_failed'))
      }
    }
  }

  private rejectPendingTerminals(code: SafeErrorCode): void {
    for (let i = this.preListenerQueue.length - 1; i >= 0; i--) {
      if (this.preListenerQueue[i]!.terminal) {
        this.preListenerQueue.splice(i, 1)
      }
    }
    for (const [id, entry] of [...this.pending]) {
      if (!entry.terminal) continue
      this.pending.delete(id)
      clearTimeout(entry.timer)
      entry.reject(new PreviewError(code))
    }
  }

  private dropPreListenerQueued(id: number): void {
    const index = this.preListenerQueue.findIndex((queued) => queued.id === id)
    if (index >= 0) this.preListenerQueue.splice(index, 1)
  }

  private deliverToHost(
    listener: (data: unknown) => void,
    id: number,
    frame: Record<string, unknown>,
  ): void {
    try {
      listener(frame)
    } catch {
      const entry = this.pending.get(id)
      if (!entry) return
      this.pending.delete(id)
      clearTimeout(entry.timer)
      entry.reject(new PreviewError('request_failed'))
    }
  }
}

export class RemoteHub {
  readonly relay: LiveRemoteRelay
  private hostClient: HostClient | null = null
  private clientDeviceId: string | null = null
  private rtcFactory: RtcFactory | null = null
  private starting: Promise<void> | null = null
  private closing: Promise<void> | null = null
  private closingStarted = false
  private closed = false
  private ready = false
  private startingClient = false
  private nextGen = 0
  private initialDisconnected: string[] = []
  private activeDataStreamOpens = 0
  private readonly activeDataStreams = new Set<MuxStream>()
  private readonly ports = new Map<string, RemoteHostPort>()
  private readonly listeners = new Set<(event: RemoteEvent) => void>()
  private identity: RemoteIdentityStatus = {
    plainTextKey: false,
    keyFailed: false,
    degraded: false,
  }
  private readonly maxInFlight: number
  private readonly maxPreListenerQueue: number
  private readonly requestTimeoutMs: number
  private readonly reportSubscriberError: (code: SafeErrorCode) => void

  constructor(
    private readonly profile: string,
    private readonly options: RemoteHubOptions = {},
  ) {
    this.maxInFlight = Math.max(1, options.maxInFlight ?? DEFAULT_MAX_IN_FLIGHT)
    this.maxPreListenerQueue = Math.min(
      this.maxInFlight,
      Math.max(1, options.maxPreListenerQueue ?? DEFAULT_MAX_PRE_LISTENER_QUEUE),
    )
    this.requestTimeoutMs = Math.max(1, options.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS)
    this.reportSubscriberError = options.onSubscriberError ?? defaultReportSubscriberError
    if (options.desktopResume !== undefined) {
      this.restoreDesktopState(options.desktopResume)
    }
    const createRelay =
      options.createRelay ??
      ((client: () => HostClient | null, changed: () => void) =>
        new LiveRemoteRelay(client, changed))
    // Pure in-memory relay controller; no I/O, account access, or network occurs in constructor.
    this.relay = createRelay(
      () => (this.closed ? null : this.hostClient),
      () => {
        if (this.closed || this.closingStarted) return
        this.syncTerminalAllowed()
        if (!this.startingClient) {
          this.emit({ type: 'changed' })
        }
      },
    )
  }

  identityStatus(): RemoteIdentityStatus {
    return { ...this.identity }
  }

  isStarted(): boolean {
    return !this.closed && (this.hostClient !== null || this.starting !== null)
  }

  generation(): number {
    return this.nextGen
  }

  disconnectedHosts(): string[] {
    if (this.closed) return []
    if (!this.hostClient) return [...this.initialDisconnected]
    const out: string[] = []
    const seen = new Set<string>()
    for (const host of this.hostClient.list()) {
      if (
        host &&
        typeof host.id === 'string' &&
        host.id.length > 0 &&
        host.id.length <= MAX_HOST_ID_CHARS &&
        !host.removed &&
        isHostDisconnected(host.connection) &&
        !seen.has(host.id)
      ) {
        seen.add(host.id)
        out.push(host.id)
        if (out.length >= MAX_DISCONNECTED_HOSTS) break
      }
    }
    return out
  }

  /**
   * Seeds explicit disconnected host IDs and generation floor before HostClient starts.
   * Rejects late restoration once start() has begun so running links are never mutated.
   */
  restoreDesktopState(raw: unknown): void {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.hostClient !== null || this.starting !== null) {
      throw new PreviewError('conflict')
    }
    const parsed = parseRemoteHubDesktopResume(raw)
    this.nextGen = Math.max(this.nextGen, parsed.generation)
    this.initialDisconnected = [...parsed.disconnected]
  }

  canSleep(): boolean {
    if (this.closed || this.closingStarted || this.closing !== null || this.starting !== null) {
      return false
    }
    if (this.ports.size > 0 || this.activeDataStreamOpens > 0) {
      return false
    }
    for (const stream of [...this.activeDataStreams]) {
      if (stream.closed) this.activeDataStreams.delete(stream)
    }
    if (this.activeDataStreams.size > 0) {
      return false
    }
    try {
      const relaySnap = this.relay.snapshot()
      if (relaySnap.enabled || relaySnap.state !== 'off' || relaySnap.candidates.length > 0) {
        return false
      }
      if (this.relay.clientOptions().relay?.token() != null) {
        return false
      }
    } catch {
      return false
    }
    if (!this.hostClient) {
      return true
    }
    for (const host of this.hostClient.list()) {
      if (!host) return false
      if (host.connection.state === 'stopped') continue
      if (
        host.connection.state === 'offline' &&
        isHostDisconnected(host.connection) &&
        host.connection.retrying !== true
      ) {
        continue
      }
      return false
    }
    return true
  }

  p2pAvailable(): boolean {
    return !this.closed && this.hostClient !== null && this.rtcFactory !== null
  }

  async start(): Promise<void> {
    if (this.closed) throw new PreviewError('session_closed')
    if (this.hostClient) return
    if (this.starting) return this.starting
    const run = this.startOnce().finally(() => {
      if (this.starting === run) this.starting = null
    })
    this.starting = run
    return run
  }

  list(): RemoteHostRow[] {
    if (this.closed || !this.hostClient) return []
    return this.hostClient.list().map(toRemoteHostRow)
  }

  /** Returns the local outbound device ID once started, or null while stopped/closed. */
  deviceId(): string | null {
    return this.closed || !this.hostClient ? null : this.clientDeviceId
  }

  /** Returns known paired host statuses from the active HostClient without auto-starting it. */
  knownHosts(): HostStatus[] {
    if (this.closed || !this.hostClient) return []
    return this.hostClient.list()
  }

  /** Reports whether an online paired host is reached directly or over a relay. */
  viaOfHost(hostId: string): 'direct' | 'relay' {
    if (this.closed || !this.hostClient) return 'relay'
    const status = this.hostClient.statusOf(hostId)
    return status !== null && status.connection.state === 'online' && 'address' in status.connection
      ? 'direct'
      : 'relay'
  }

  /** Opens a data-lane MuxStream to an already-online paired host without auto-starting RemoteHub. */
  openDataStream(
    hostId: string,
    target: LaneTarget,
    meta?: Record<string, unknown>,
    options?: OpenDataStreamOptions,
  ): Promise<MuxStream> {
    if (this.closed) return Promise.reject(new PreviewError('session_closed'))
    if (typeof hostId !== 'string' || hostId.length === 0 || hostId.length > MAX_HOST_ID_CHARS) {
      return Promise.reject(new PreviewError('invalid_request'))
    }
    if (!this.hostClient || !this.hostClient.online(hostId)) {
      return Promise.reject(new PreviewError('agent_unavailable'))
    }
    if (typeof this.hostClient.openDataStream !== 'function') {
      return Promise.reject(new PreviewError('operation_restricted'))
    }
    this.activeDataStreamOpens++
    return this.hostClient
      .openDataStream(hostId, target, meta, options)
      .then((stream) => {
        if (
          stream &&
          !stream.closed &&
          (typeof stream.onClose === 'function' || typeof stream.done?.finally === 'function')
        ) {
          this.activeDataStreams.add(stream)
          const release = () => {
            this.activeDataStreams.delete(stream)
          }
          if (typeof stream.onClose === 'function') {
            try {
              stream.onClose(release)
            } catch {
              this.activeDataStreams.delete(stream)
            }
          } else {
            void stream.done.finally(release)
          }
        }
        return stream
      })
      .finally(() => {
        this.activeDataStreamOpens--
      })
  }

  /**
   * Opens a data-lane MuxStream only when `hostId` is still online on the exact `generation`.
   * Prevents stale tunnel or port-discovery requests from binding to a reconnected session.
   */
  openDataStreamForGeneration(
    hostId: string,
    generation: number,
    target: LaneTarget,
    meta?: Record<string, unknown>,
    options?: OpenDataStreamOptions,
  ): Promise<MuxStream> {
    if (!Number.isSafeInteger(generation) || generation <= 0) {
      return Promise.reject(new PreviewError('invalid_request'))
    }
    try {
      const active = this.activeOnlinePort(hostId)
      if (active.generation !== generation) {
        return Promise.reject(new PreviewError('session_closed'))
      }
    } catch (error) {
      return Promise.reject(error)
    }
    return this.openDataStream(hostId, target, meta, options)
  }

  client(): HostClient {
    if (this.closed) throw new PreviewError('session_closed')
    if (!this.hostClient) throw new PreviewError('session_not_started')
    return this.hostClient
  }

  port(hostId: string): HostRequester {
    return this.activeOnlinePort(hostId).asRequester()
  }

  /**
   * Returns a HostRequester bound to the host's current online port and connection generation,
   * without starting RemoteHub or opening any new connection.
   */
  workspacePort(hostId: string): { generation: number; port: HostRequester } {
    const active = this.activeOnlinePort(hostId)
    return {
      generation: active.generation,
      port: active.asRequester(),
    }
  }

  settingsGeneration(hostId: string): number | null {
    const port = this.ports.get(hostId)
    return !this.closed && this.hostClient?.online(hostId) && port && !port.isClosed
      ? port.generation
      : null
  }

  marketAdminPort(hostId: string): RemoteMarketAdmin {
    return this.activeOnlinePort(hostId).asMarketAdminPort()
  }

  settingsPort(hostId: string) {
    return this.activeOnlinePort(hostId).asSettingsPort()
  }

  updatesPort(hostId: string) {
    return this.activeOnlinePort(hostId).asUpdatesPort()
  }

  dataControlPort(hostId: string): RemoteDataControlPort {
    return this.activeOnlinePort(hostId).asDataControlPort()
  }

  /**
   * Reads `remote.status` over an already-online paired host connection without starting
   * RemoteHub or initiating any new connection. Returns the active port generation so callers
   * can reject stale replies after reconnects or disconnects.
   */
  async readRemoteStatus(hostId: string): Promise<{ generation: number; status: RemoteStatus }> {
    const port = this.activeOnlinePort(hostId)
    const status = await port.readRemoteStatus()
    return { generation: port.generation, status }
  }

  terminalPort(hostId: string): RemoteTerminalPort {
    return this.activeOnlinePort(hostId).asTerminalPort()
  }

  private activeOnlinePort(hostId: string): RemoteHostPort {
    if (this.closed) throw new PreviewError('session_closed')
    if (typeof hostId !== 'string' || hostId.length === 0 || hostId.length > MAX_HOST_ID_CHARS) {
      throw new PreviewError('invalid_request')
    }
    if (!this.hostClient || !this.hostClient.online(hostId)) {
      throw new PreviewError('agent_unavailable')
    }
    const active = this.ports.get(hostId)
    if (!active || active.isClosed) {
      throw new PreviewError('agent_unavailable')
    }
    return active
  }

  subscribe(listener: (event: RemoteEvent) => void): () => void {
    if (this.closed) return () => {}
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  async close(): Promise<void> {
    if (this.closing) return this.closing
    if (this.closingStarted) return
    this.closingStarted = true
    this.ready = false
    // Close relay first while hostClient is still reachable so it can revoke tokens and leaveRelay().
    try {
      this.relay.close()
    } catch (error) {
      this.reportSubscriberError(toSafeErrorCode(error, 'cleanup_failed'))
    }
    this.closed = true
    const run = (async () => {
      const starting = this.starting
      if (starting) {
        await starting.catch(() => {})
      }
      const ports = [...this.ports.values()]
      for (const port of ports) {
        port.close()
      }
      this.ports.clear()
      this.activeDataStreams.clear()
      const client = this.hostClient
      this.hostClient = null
      this.clientDeviceId = null
      this.rtcFactory = null
      try {
        await client?.stop()
      } finally {
        this.listeners.clear()
      }
    })()
    this.closing = run
    return run
  }

  private async startOnce(): Promise<void> {
    await prepareRemoteFolder(this.profile)
    if (this.closed) throw new PreviewError('session_closed')

    const { HostClient, HostStore, installNodeRemoteRuntime, loadPeers } =
      await import('./live-remote-runtime').catch(() => {
        throw new PreviewError('host_start_failed')
      })
    if (this.closed) throw new PreviewError('session_closed')
    installNodeRemoteRuntime()

    const cipher = this.options.cipher ?? liveIdentityCipher
    const loadKey = this.options.loadKey ?? loadDeviceKey
    let deviceIdentity: RemoteIdentity
    try {
      deviceIdentity = await loadKey(this.profile, cipher)
    } catch (error) {
      this.identity = { plainTextKey: false, keyFailed: true, degraded: true }
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }
    this.identity = {
      plainTextKey: deviceIdentity.plainText,
      keyFailed: false,
      degraded: deviceIdentity.plainText,
    }
    if (this.closed) throw new PreviewError('session_closed')

    let key: Awaited<ReturnType<typeof importKeyPair>>
    let ownDeviceId: string
    let hosts: HostStore
    let platform: string
    try {
      await checkHostsStore(this.profile)
      key = await importKeyPair(Buffer.from(deviceIdentity.privateKey, 'base64'))
      ownDeviceId = createHash('sha256').update(key.publicKey).digest('hex').slice(0, 32)
      const loadHosts = this.options.loadHosts ?? ((dir, log) => HostStore.load(dir, log))
      hosts = await loadHosts(this.profile, hostStoreLog)
      platform = await (this.options.platform ?? defaultPlatform)()
    } catch (error) {
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }
    if (this.closed) {
      await hosts.flush().catch(() => {})
      throw new PreviewError('session_closed')
    }

    const loadPeersFn = this.options.loadPeers ?? loadPeers
    let rtcFactory: RtcFactory | null = null
    let p2pLogged = false
    const trackedP2pLog: LogFn = (level, message) => {
      if (level === 'warn' || level === 'error') p2pLogged = true
      p2pLog(level, message)
    }
    try {
      const loadedFactory = await loadPeersFn(trackedP2pLog)
      rtcFactory = typeof loadedFactory === 'function' ? loadedFactory : null
      if (!rtcFactory && !p2pLogged) {
        logCode('warn', 'remote_p2p_unavailable')
      }
    } catch {
      if (!p2pLogged) logCode('warn', 'remote_p2p_unavailable')
    }
    if (this.closed) {
      await hosts.flush().catch(() => {})
      throw new PreviewError('session_closed')
    }
    this.rtcFactory = rtcFactory

    const hostName = this.options.hostName ?? hostname
    let dirtyDuringStart = false
    const clientOptions: HostClientOptions = {
      key,
      hosts,
      client: {
        kind: 'desktop',
        version: this.options.version ?? version,
        platform,
      },
      // Side browser is out of scope for GPUI; never advertise browser capability.
      browser: false,
      // Disable background auto-heal discovery; relay discovery is explicit-only.
      autoHealMs: null,
      ...(this.initialDisconnected.length > 0
        ? { disconnected: [...this.initialDisconnected] }
        : {}),
      ...(this.options.relayPreference ? { relayPreference: this.options.relayPreference() } : {}),
      name: () => normalizeDeviceName(hostName()) ?? 'Oinas',
      openMainPort: (hostId) => this.openMainPort(hostId),
      hostPortClosed: (hostId) => this.handleHostPortClosed(hostId),
      ...this.relayClientOptions(),
      peers: () => this.peerSystem(),
      changed: () => {
        if (this.closed || this.closingStarted) return
        this.syncTerminalAllowed()
        if (!this.ready) {
          dirtyDuringStart = true
          return
        }
        this.emit({ type: 'changed' })
      },
      pairing: (pairId, state) => {
        if (this.closed || this.closingStarted) return
        this.emit({ type: 'pairing', pairId, state })
      },
      log: hostClientLog,
      ...(this.options.clientOptions ?? {}),
    }

    const hostClient = this.options.createClient
      ? this.options.createClient(clientOptions)
      : new HostClient(clientOptions)

    if (this.closed) {
      await hostClient.stop().catch(() => {})
      throw new PreviewError('session_closed')
    }

    this.hostClient = hostClient
    this.clientDeviceId = ownDeviceId
    this.ready = false
    this.startingClient = true
    try {
      hostClient.start()
    } catch (error) {
      this.hostClient = null
      this.clientDeviceId = null
      this.rtcFactory = null
      await hostClient.stop().catch(() => {})
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    } finally {
      this.startingClient = false
    }
    this.ready = true
    if (dirtyDuringStart && !this.closed && !this.closing) {
      this.emit({ type: 'changed' })
    }
  }

  private async openMainPort(hostId: string): Promise<PortChannel | null> {
    if (this.closed || !this.hostClient) return null
    const previous = this.ports.get(hostId)
    if (previous) {
      previous.close()
    }
    if (this.nextGen >= Number.MAX_SAFE_INTEGER) {
      return null
    }
    const generation = ++this.nextGen
    const port: RemoteHostPort = new RemoteHostPort(
      hostId,
      generation,
      this.maxInFlight,
      this.maxPreListenerQueue,
      this.requestTimeoutMs,
      {
        isActive: () => !this.closed && this.ports.get(hostId) === port,
        isOnline: () => !this.closed && this.hostClient !== null && this.hostClient.online(hostId),
        isTerminalAllowed: () => this.isTerminalAllowed(hostId),
        onReady: () => {
          if (!this.closed && this.ready && this.ports.get(hostId) === port) {
            port.syncAllowed()
            this.emit({ type: 'changed' })
          }
        },
        onEvent: (event) => {
          if (!this.closed && this.ports.get(hostId) === port) {
            this.emit({ type: 'event', hostId, event })
          }
        },
        onResync: () => {
          if (!this.closed && this.ports.get(hostId) === port) {
            this.emit({ type: 'resync', hostId })
          }
        },
        onClosed: () => {
          if (this.ports.get(hostId) === port) {
            this.ports.delete(hostId)
            this.emit({ type: 'closed', hostId })
          }
        },
        onSubscriberError: (code) => {
          this.reportSubscriberError(code)
        },
      },
    )
    this.ports.set(hostId, port)
    return port
  }

  private relayEnabled(): boolean {
    return !this.closed && !this.closingStarted && this.relay.snapshot().enabled === true
  }

  private relayClientOptions(): Pick<HostClientOptions, 'relay' | 'account'> {
    const raw = this.relay.clientOptions()
    const rawRelay = raw.relay
    const rawAccount = raw.account
    const gatedRelay: RelayClient | undefined = rawRelay
      ? {
          ...rawRelay,
          token: () => (this.relayEnabled() ? rawRelay.token() : null),
          openSocket: (url, pin) => {
            if (!this.relayEnabled() || rawRelay.token() === null) {
              throw new PreviewError('operation_restricted')
            }
            return rawRelay.openSocket(url, pin)
          },
          ...(rawRelay.fetchJson
            ? {
                fetchJson: (url, token, pin) => {
                  if (!this.relayEnabled() || rawRelay.token() === null) {
                    return Promise.reject(new PreviewError('operation_restricted'))
                  }
                  return rawRelay.fetchJson!(url, token, pin)
                },
              }
            : {}),
          // Strictly forbid self-hosted/own relay paths from this outbound official relay hub.
          ownRelay: () => null,
          ownRelays: () => [],
        }
      : undefined
    return {
      ...(gatedRelay ? { relay: gatedRelay } : {}),
      ...(rawAccount ? { account: () => (this.relayEnabled() ? rawAccount() : null) } : {}),
    }
  }

  private peerSystem(): PeerSystem | null {
    if (this.closed || this.closingStarted || !this.rtcFactory) return null
    const create = this.rtcFactory
    const customStun = this.options.stunServers
    return {
      create,
      stun: () => {
        if (this.closed || this.closingStarted) return []
        if (customStun) return selectStunServers(customStun())
        if (!this.relayEnabled()) return []
        return selectStunServers(this.relay.stunServers())
      },
    }
  }

  private isTerminalAllowed(hostId: string): boolean {
    if (this.closed || !this.hostClient || !this.hostClient.online(hostId)) return false
    const status = this.hostClient.statusOf(hostId)
    return (
      status !== null && status.connection.state === 'online' && status.connection.terminal === true
    )
  }

  private syncTerminalAllowed(): void {
    for (const port of [...this.ports.values()]) {
      port.syncAllowed()
    }
  }

  private handleHostPortClosed(hostId: string): void {
    const active = this.ports.get(hostId)
    if (active) {
      active.close()
    }
  }

  private emit(event: RemoteEvent): void {
    for (const listener of [...this.listeners]) {
      try {
        listener(event)
      } catch (error) {
        // Isolate subscriber errors while logging only a static safe error code.
        this.reportSubscriberError(toSafeErrorCode(error, 'request_failed'))
      }
    }
  }
}
