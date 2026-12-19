// Inbound direct-connection session hosting service for GPUI `--live` mode.
// Off by default on every startup and starts only on explicit user confirmation.
// Reuses RemoteServer, PairingCodes, DeviceStore, ActivityLog, DirectListener,
// loadIdentity, and AgentHost.connect over a production worker_threads MessageChannel
// bridge with strict capability isolation (no terminal, admin RPC, relay, reverse
// control, side browser, or auto-approval).
import { randomInt } from 'node:crypto'
import { chmod, lstat, mkdir, stat } from 'node:fs/promises'
import { hostname } from 'node:os'
import { isAbsolute, join } from 'node:path'
import process from 'node:process'
import { isDeepStrictEqual } from 'node:util'
import { MessageChannel, type MessagePort } from 'node:worker_threads'
import type { DirectStatus } from '@shared/host-control'
import { writeLog, type LogLevel } from '@shared/log/process-log'
import type { Platform } from '@shared/platform'
import type { PortChannel } from '@shared/port-channel'
import { addressText, isPort, MIN_OWN_PORT } from '@shared/remote/address'
import {
  DEVICE_ID,
  normalizeDeviceName,
  parsePortDevice,
  type PairedDevice,
  type PortDevice,
} from '@shared/remote/device'
import { importKeyPair } from '@shared/remote/noise'
import { PAIRING_URL, parsePairingLink, type PairingState } from '@shared/remote/pairing'
import type { DirectAddress } from '@shared/remote/protocol'
import type { DirectSettings } from '@shared/settings'
import { version } from '../../../package.json'
import type { AgentHost } from '../../../src/agent-host/host'
import type { LogFn } from '../../../src/agent-host/storage'
import { privateFolder } from '../../../src/daemon/key'
import { readJsonFile } from '../../../src/host-services/json-file'
import {
  loadIdentity,
  type IdentityCipher,
  type RemoteIdentity,
} from '../../../src/host-services/remote-identity'
import { nodeSystemNameForRun } from '../../../src/host-services/system-name'
import { ActivityLog } from '../../../src/remote-host/activity'
import { DeviceStore } from '../../../src/remote-host/devices'
import { DirectListener, type DirectListenerOptions } from '../../../src/remote-host/direct'
import { installNodeRemoteRuntime } from '../../../src/remote-host/node-channel'
import { PairingCodes } from '../../../src/remote-host/pairing'
import { RemoteServer } from '../../../src/remote-host/server'
import { clearUploads } from '../../../src/remote-host/uploads'
import { liveIdentityCipher } from './live-identity-cipher'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const IDENTITY_FILE = ['remote', 'identity.json'] as const
const DEVICES_FILE = ['remote', 'devices.json'] as const
const ACTIVITY_FILE = ['remote', 'activity.json'] as const
const UPLOADS_DIR = ['remote', 'uploads'] as const
const DEVICES_SCHEMA_VERSION = 1
const PRIVATE_FILE_MODE = 0o600

const MAX_DEVICES_SHOWN = 200
const MAX_ADDRESSES_SHOWN = 64
const MAX_LABEL_CHARS = 128
const MAX_PLATFORM_CHARS = 64
const MAX_ADDRESS_CHARS = 300
const MAX_REASON_CHARS = 64

const STATUS_KEYS = new Set(['action'])
const START_KEYS = new Set(['action', 'confirmed', 'port'])
const STOP_KEYS = new Set(['action'])
const INVITE_KEYS = new Set(['action'])
const CANCEL_KEYS = new Set(['action', 'codeId'])
const ANSWER_KEYS = new Set(['action', 'codeId', 'accept'])
const REVOKE_KEYS = new Set(['action', 'deviceId', 'confirmed', 'revision'])
const COPY_KEYS = new Set(['action', 'codeId'])

const PAIRING_LINK_PREFIX = `${PAIRING_URL}#`.toLowerCase()

export type HostingLogCode =
  | 'hosting_storage_newer_version'
  | 'hosting_storage_corrupt'
  | 'hosting_storage_write_failed'
  | 'hosting_storage_invalid_ids'
  | 'hosting_listener_bind_failed'
  | 'hosting_listener_interfaces_failed'
  | 'hosting_listener_error'
  | 'hosting_identity_failed'
  | 'hosting_port_bridge_failed'
  | 'hosting_native_attach_failed'
  | 'hosting_native_unbind_failed'
  | 'hosting_server_warn'
  | 'hosting_server_error'

export type HostingLogWriter = (level: LogLevel, source: 'hosting', code: HostingLogCode) => void

function defaultLogWriter(level: LogLevel, source: 'hosting', code: HostingLogCode): void {
  writeLog(level, source, code)
}

function createStorageLog(writer: HostingLogWriter): LogFn {
  return (level, message) => {
    if (level !== 'warn' && level !== 'error') return
    if (message.includes('newer than this app understands')) {
      writer(level, 'hosting', 'hosting_storage_newer_version')
      return
    }
    if (message.includes('Could not write')) {
      writer(level, 'hosting', 'hosting_storage_write_failed')
      return
    }
    if (message.includes('Dropped devices whose id is not their key')) {
      writer(level, 'hosting', 'hosting_storage_invalid_ids')
      return
    }
    if (message.includes('could not be read')) {
      writer(level, 'hosting', 'hosting_storage_corrupt')
      return
    }
    writer(
      level,
      'hosting',
      level === 'error' ? 'hosting_storage_write_failed' : 'hosting_storage_corrupt',
    )
  }
}

function createListenerLog(writer: HostingLogWriter): LogFn {
  return (level, message) => {
    if (level !== 'warn' && level !== 'error') return
    if (message.includes('cannot listen on port')) {
      writer(level, 'hosting', 'hosting_listener_bind_failed')
      return
    }
    if (message.includes('network interfaces')) {
      writer(level, 'hosting', 'hosting_listener_interfaces_failed')
      return
    }
    writer(level, 'hosting', 'hosting_listener_error')
  }
}

function createServerLog(writer: HostingLogWriter): LogFn {
  return (level) => {
    if (level === 'error') {
      writer('error', 'hosting', 'hosting_server_error')
    } else if (level === 'warn') {
      writer('warn', 'hosting', 'hosting_server_warn')
    }
  }
}

export type WireHostingState = 'off' | 'listening' | 'failed'
export type WireHostingFailureReason = 'port_in_use' | 'not_permitted' | 'other'
export type WireHostingPairingState = 'waiting' | 'confirm' | 'added' | 'void'

export interface WireHostingDevice {
  id: string
  name: string
  platform: string
  online: boolean
}

export interface WireHostingPairing {
  codeId: number
  state: WireHostingPairingState
  expiresAt?: number
  name?: string
  platform?: string
  code?: string
  reason?: string
}

export interface WireHostingSnapshot {
  revision: number
  state: WireHostingState
  port?: number
  reason?: WireHostingFailureReason
  plainTextKey: boolean
  addresses: string[]
  devices: WireHostingDevice[]
  pairing: WireHostingPairing | null
}

export interface WireHostingCopyResult {
  codeId: number
  link: string
  expiresAt: number
}

export interface HostingDirectListener {
  readonly status: DirectStatus
  apply(settings: DirectSettings | undefined): Promise<void>
  stop(): void
}

export interface HostingNativeBridge {
  attach(router: RemoteServer['dataLaneRouter']): () => void
}

/** Optional runtime native bridge (`native`) and dependency overrides for isolated unit tests. */
export interface HostingServiceOptions {
  cipher?: IdentityCipher
  loadKey?: (userDataPath: string, cipher: IdentityCipher) => Promise<RemoteIdentity>
  createListener?: (options: DirectListenerOptions) => HostingDirectListener
  writeLog?: HostingLogWriter
  pickPort?: () => number
  hostName?: () => string
  platform?: Platform
  systemName?: () => Promise<string>
  version?: string
  now?: () => number
  ttlMs?: number
  resumeMs?: number
  native?: HostingNativeBridge | undefined
}

type SnapshotBody = Omit<WireHostingSnapshot, 'revision'>

type ParsedRequest =
  | { action: 'status' }
  | { action: 'start'; port?: number }
  | { action: 'stop' }
  | { action: 'invite' }
  | { action: 'cancel'; codeId: number }
  | { action: 'answer'; codeId: number; accept: boolean }
  | { action: 'revoke'; deviceId: string; revision: number }
  | { action: 'copy'; codeId: number }

interface ActiveHosting {
  readonly generation: number
  readonly server: RemoteServer
  readonly pairing: PairingCodes
  readonly listener: HostingDirectListener
  readonly devices: DeviceStore
  readonly activity: ActivityLog
  readonly openPorts: Set<PortChannel>
  port: number
  boundPort: number | null
  unbindNative: (() => void) | null
}

interface PendingInviteLink {
  codeId: number
  link: string
  expiresAt: number
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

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

function parseStartPort(value: unknown): number | undefined {
  if (value === undefined) return undefined
  if (!isPort(value) || value < MIN_OWN_PORT) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseDeviceIdParam(value: unknown): string {
  if (typeof value !== 'string' || !DEVICE_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'status':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'status' }
    case 'start':
      checkAllowedKeys(data, START_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'start', port: parseStartPort(data.port) }
    case 'stop':
      checkAllowedKeys(data, STOP_KEYS)
      return { action: 'stop' }
    case 'invite':
      checkAllowedKeys(data, INVITE_KEYS)
      return { action: 'invite' }
    case 'cancel':
      checkAllowedKeys(data, CANCEL_KEYS)
      return { action: 'cancel', codeId: requirePositiveInt(data.codeId) }
    case 'answer':
      checkAllowedKeys(data, ANSWER_KEYS)
      if (!Object.hasOwn(data, 'accept') || typeof data.accept !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'answer',
        codeId: requirePositiveInt(data.codeId),
        accept: data.accept,
      }
    case 'revoke':
      checkAllowedKeys(data, REVOKE_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'revoke',
        deviceId: parseDeviceIdParam(data.deviceId),
        revision: requirePositiveInt(data.revision),
      }
    case 'copy':
      checkAllowedKeys(data, COPY_KEYS)
      return { action: 'copy', codeId: requirePositiveInt(data.codeId) }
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

function randomDirectPort(): number {
  return randomInt(49152, 65536)
}

async function defaultSystemName(): Promise<string> {
  return (await nodeSystemNameForRun()).trim()
}

// Reject symlinks, junctions, and hardlinks under the profile so host identity and device state
// cannot be redirected outside the locked GPUI profile.
async function checkProfilePath(filePath: string, folder = false): Promise<void> {
  const info = await lstat(filePath).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    throw new PreviewError('host_start_failed')
  })
  if (info && (folder ? !info.isDirectory() : !info.isFile() || info.nlink !== 1)) {
    throw new PreviewError('operation_restricted')
  }
}

function validateProfileRoot(profile: string): string {
  if (
    typeof profile !== 'string' ||
    !isAbsolute(profile) ||
    profile.includes('\0') ||
    hasControlOrSurrogate(profile)
  ) {
    throw new PreviewError('operation_restricted')
  }
  return profile
}

async function checkHostingPaths(profile: string): Promise<void> {
  const root = validateProfileRoot(profile)
  const remoteDir = join(root, 'remote')
  const identityFile = join(root, ...IDENTITY_FILE)
  const devicesFile = join(root, ...DEVICES_FILE)
  const activityFile = join(root, ...ACTIVITY_FILE)
  const uploadsDir = join(root, ...UPLOADS_DIR)
  await checkProfilePath(remoteDir, true)
  await checkProfilePath(identityFile)
  await checkProfilePath(`${identityFile}.tmp`)
  await checkProfilePath(devicesFile)
  await checkProfilePath(`${devicesFile}.tmp`)
  await checkProfilePath(activityFile)
  await checkProfilePath(`${activityFile}.tmp`)
  await checkProfilePath(uploadsDir, true)
}

async function prepareHostingFolder(profile: string): Promise<void> {
  await checkHostingPaths(profile)
  const remoteDir = join(profile, 'remote')
  if (process.platform === 'win32') {
    await mkdir(remoteDir, { recursive: true })
  } else {
    await privateFolder(remoteDir)
  }
}

async function ensurePrivateIdentityMode(profile: string): Promise<void> {
  if (process.platform === 'win32') return
  const file = join(profile, ...IDENTITY_FILE)
  await checkProfilePath(file)
  const info = await stat(file).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    throw error
  })
  if (info && (info.mode & 0o077) !== 0) {
    await chmod(file, PRIVATE_FILE_MODE)
  }
}

/** Read-only peek of persisted settings.json direct port (never writes or creates files). */
async function readConfiguredDirectPort(profile: string): Promise<number | null> {
  const file = join(profile, 'settings.json')
  await checkProfilePath(file)
  const read = await readJsonFile(file)
  if (read.kind !== 'ok' || !isRecord(read.value)) return null
  const remote = read.value.remote
  if (!isRecord(remote) || !isRecord(remote.direct)) return null
  const port = remote.direct.port
  return isPort(port) && port >= MIN_OWN_PORT ? port : null
}

/** Read-only peek of persisted identity plainText flag (never creates, decrypts, or quarantines). */
async function peekPlainTextKey(profile: string): Promise<boolean> {
  const file = join(profile, ...IDENTITY_FILE)
  const read = await readJsonFile(file)
  if (read.kind !== 'ok' || !isRecord(read.value)) return false
  if (read.value.encrypted === false) return true
  return read.value.plainText === true
}

/** Rejects a newer-schema `devices.json` before `JsonFile.load()` can turn it read-only empty. */
async function assertSupportedDevicesVersion(
  profile: string,
  writer: HostingLogWriter,
): Promise<void> {
  const file = join(profile, ...DEVICES_FILE)
  const read = await readJsonFile(file)
  if (
    read.kind === 'ok' &&
    isRecord(read.value) &&
    typeof read.value.version === 'number' &&
    read.value.version > DEVICES_SCHEMA_VERSION
  ) {
    writer('warn', 'hosting', 'hosting_storage_newer_version')
    throw new PreviewError('operation_restricted')
  }
}

/** Verifies `devices.json` on disk persisted the removal of `deviceId`. */
async function verifyDeviceRemovalPersisted(
  profile: string,
  deviceId: string,
  writer: HostingLogWriter,
): Promise<void> {
  const file = join(profile, ...DEVICES_FILE)
  const read = await readJsonFile(file)
  if (
    read.kind !== 'ok' ||
    !isRecord(read.value) ||
    read.value.version !== DEVICES_SCHEMA_VERSION ||
    !Array.isArray(read.value.devices)
  ) {
    writer('error', 'hosting', 'hosting_storage_write_failed')
    throw new PreviewError('request_failed')
  }
  const stillPresent = read.value.devices.some((entry) => isRecord(entry) && entry.id === deviceId)
  const recordedRemoved =
    Array.isArray(read.value.removed) &&
    read.value.removed.some((entry) => isRecord(entry) && entry.id === deviceId)
  if (stillPresent || !recordedRemoved) {
    writer('error', 'hosting', 'hosting_storage_write_failed')
    throw new PreviewError('request_failed')
  }
}

/** Read-only peek of persisted paired devices while hosting is off (never creates or quarantines). */
async function peekStoredDevices(
  profile: string,
  writer: HostingLogWriter,
): Promise<WireHostingDevice[]> {
  const file = join(profile, ...DEVICES_FILE)
  const read = await readJsonFile(file)
  if (read.kind !== 'ok' || !isRecord(read.value)) {
    return []
  }
  if (typeof read.value.version === 'number' && read.value.version > DEVICES_SCHEMA_VERSION) {
    writer('warn', 'hosting', 'hosting_storage_newer_version')
    return []
  }
  if (!Array.isArray(read.value.devices)) {
    return []
  }
  const seen = new Set<string>()
  const out: WireHostingDevice[] = []
  for (const raw of read.value.devices) {
    if (!isRecord(raw) || typeof raw.id !== 'string' || !DEVICE_ID.test(raw.id)) continue
    if (seen.has(raw.id)) continue
    seen.add(raw.id)
    out.push({
      id: raw.id,
      name: sanitizeText(raw.name, MAX_LABEL_CHARS) ?? raw.id,
      platform: sanitizeText(raw.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
      online: false,
    })
    if (out.length >= MAX_DEVICES_SHOWN) break
  }
  return out
}

function projectDevice(device: PairedDevice, onlineIds: ReadonlySet<string>): WireHostingDevice {
  return {
    id: device.id,
    name: sanitizeText(device.name, MAX_LABEL_CHARS) ?? device.id,
    platform: sanitizeText(device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
    online: onlineIds.has(device.id),
  }
}

function projectAddresses(addresses: readonly DirectAddress[]): string[] {
  const out: string[] = []
  const seen = new Set<string>()
  for (const addr of addresses) {
    const formatted = sanitizeText(addressText(addr), MAX_ADDRESS_CHARS)
    if (!formatted || seen.has(formatted)) continue
    seen.add(formatted)
    out.push(formatted)
    if (out.length >= MAX_ADDRESSES_SHOWN) break
  }
  return out
}

/**
 * Production in-process `PortChannel` pair backed by `node:worker_threads` `MessageChannel`.
 * Preserves structured-clone isolation (including `ArrayBuffer` transfers/copies), queues
 * early messages until `onMessage` is registered, and propagates close cleanly across ends.
 */
function createMessagePortPair(): [PortChannel, PortChannel] {
  const { port1, port2 } = new MessageChannel()
  const wrap = (port: MessagePort): PortChannel => {
    let open = true
    let closed = false
    let listener: ((data: unknown) => void) | null = null
    const waiting: unknown[] = []
    const closeListeners: (() => void)[] = []

    const finishClose = (): void => {
      if (closed) return
      open = false
      closed = true
      waiting.length = 0
      listener = null
      for (const notify of closeListeners.splice(0)) {
        try {
          notify()
        } catch {
          // Ignore close listener failures during teardown.
        }
      }
    }

    port.on('message', (data: unknown) => {
      if (!open) return
      if (listener) listener(data)
      else waiting.push(data)
    })
    port.on('messageerror', () => {
      if (!open) return
      open = false
      port.close()
    })
    port.on('close', finishClose)
    port.unref()

    return {
      send(message: unknown): void {
        if (!open) return
        try {
          port.postMessage(message)
        } catch {
          open = false
          port.close()
        }
      },
      onMessage(next: (data: unknown) => void): void {
        if (!open) return
        listener = next
        for (const message of waiting.splice(0)) {
          if (!open) break
          next(message)
        }
      },
      onClose(next: () => void): void {
        if (closed) queueMicrotask(next)
        else closeListeners.push(next)
      },
      close(): void {
        if (!open) return
        open = false
        port.close()
      },
    }
  }
  return [wrap(port1), wrap(port2)]
}

function isPairingActive(pairing: WireHostingPairing | null): boolean {
  return pairing !== null && (pairing.state === 'waiting' || pairing.state === 'confirm')
}

export class HostingService {
  private closed = false
  private closingPromise: Promise<void> | null = null
  private queue: Promise<void> = Promise.resolve()
  private generation = 0
  private active: ActiveHosting | null = null
  private revision = 0
  private nextCodeId = 0
  private lastPort: number | null = null
  private plainTextKey = false
  private offDevices: WireHostingDevice[] = []
  private activePairing: WireHostingPairing | null = null
  private lastAddedDeviceId: string | null = null
  private pendingLink: PendingInviteLink | null = null
  private pendingConfirmName: string | null = null
  private suppressEmit = false
  private lastBody: SnapshotBody | null = null
  private shownDeviceIds = new Set<string>()
  private readonly now: () => number
  private readonly logWriter: HostingLogWriter
  private readonly storageLog: LogFn
  private readonly listenerLog: LogFn
  private readonly serverLog: LogFn

  constructor(
    private readonly ctx: ServiceContext,
    private readonly host: Pick<AgentHost, 'connect'>,
    private readonly options: HostingServiceOptions = {},
  ) {
    this.now = options.now ?? Date.now
    this.logWriter = options.writeLog ?? defaultLogWriter
    this.storageLog = createStorageLog(this.logWriter)
    this.listenerLog = createListenerLog(this.logWriter)
    this.serverLog = createServerLog(this.logWriter)
  }

  private enqueue<T>(task: () => Promise<T>): Promise<T> {
    const next = this.queue.then(task)
    this.queue = next.then(
      () => undefined,
      () => undefined,
    )
    return next
  }

  private clearSecrets(): void {
    this.pendingLink = null
    this.pendingConfirmName = null
  }

  private buildBody(): SnapshotBody {
    const active = this.active
    if (!active) {
      return {
        state: 'off',
        plainTextKey: this.plainTextKey,
        addresses: [],
        devices: this.offDevices.map((device) => ({ ...device, online: false })),
        pairing: null,
      }
    }
    const direct = active.listener.status
    const onlineIds = new Set(active.server.online())
    const devices = active.devices
      .list()
      .slice(0, MAX_DEVICES_SHOWN)
      .map((device) => projectDevice(device, onlineIds))
    const pairing = this.activePairing ? { ...this.activePairing } : null
    if (direct.state === 'listening') {
      return {
        state: 'listening',
        port: direct.port,
        plainTextKey: this.plainTextKey,
        addresses: projectAddresses(direct.addresses),
        devices,
        pairing,
      }
    }
    if (direct.state === 'failed') {
      return {
        state: 'failed',
        port: direct.port,
        reason: direct.reason,
        plainTextKey: this.plainTextKey,
        addresses: [],
        devices,
        pairing,
      }
    }
    return {
      state: 'off',
      plainTextKey: this.plainTextKey,
      addresses: [],
      devices,
      pairing,
    }
  }

  private commitSnapshot(body: SnapshotBody, alwaysIncrement: boolean): WireHostingSnapshot | null {
    if (!alwaysIncrement && this.lastBody && isDeepStrictEqual(this.lastBody, body)) {
      return null
    }
    this.lastBody = body
    this.shownDeviceIds = new Set(body.devices.map((device) => device.id))
    return {
      revision: ++this.revision,
      ...body,
    }
  }

  private emitIfChanged(): void {
    if (this.closed || this.suppressEmit) return
    const snapshot = this.commitSnapshot(this.buildBody(), false)
    if (snapshot) {
      this.ctx.emit(0, snapshot)
    }
  }

  private applyPairingState(generation: number, codeId: number, state: PairingState): void {
    if (this.closed || this.active?.generation !== generation) return
    if (this.activePairing && codeId < this.activePairing.codeId) return
    switch (state.state) {
      case 'waiting':
        this.pendingLink = { codeId, link: state.link, expiresAt: state.expiresAt }
        this.pendingConfirmName = null
        this.lastAddedDeviceId = null
        this.activePairing = {
          codeId,
          state: 'waiting',
          expiresAt: state.expiresAt,
        }
        break
      case 'confirm':
        this.pendingLink = null
        this.pendingConfirmName = normalizeDeviceName(state.device.name) ?? 'Device'
        this.lastAddedDeviceId = null
        this.activePairing = {
          codeId,
          state: 'confirm',
          name: sanitizeText(state.device.name, MAX_LABEL_CHARS) ?? 'Device',
          platform: sanitizeText(state.device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
          ...(typeof state.code === 'string' && /^\d{6}$/.test(state.code)
            ? { code: state.code }
            : {}),
        }
        break
      case 'added':
        this.clearSecrets()
        this.lastAddedDeviceId = state.device.id
        this.activePairing = {
          codeId,
          state: 'added',
          name: sanitizeText(state.device.name, MAX_LABEL_CHARS) ?? state.device.id,
          platform: sanitizeText(state.device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
        }
        break
      case 'void':
        this.clearSecrets()
        this.lastAddedDeviceId = null
        this.activePairing = {
          codeId,
          state: 'void',
          reason: sanitizeText(state.reason, MAX_REASON_CHARS) ?? 'closed',
        }
        break
    }
    this.emitIfChanged()
  }

  private async openAgentPortForDevice(
    generation: number,
    rawDevice: PortDevice,
  ): Promise<PortChannel | null> {
    const active = this.active
    if (this.closed || !active || active.generation !== generation) return null
    const parsed = parsePortDevice(rawDevice)
    if (!parsed) return null
    // Side browser is out of scope for GPUI; never advertise or forward browser capability.
    const safeDevice: PortDevice = { ...parsed }
    delete safeDevice.browser
    const [remoteEnd, hostEnd] = createMessagePortPair()
    const untrack = (): void => {
      active.openPorts.delete(remoteEnd)
      active.openPorts.delete(hostEnd)
    }
    active.openPorts.add(remoteEnd)
    active.openPorts.add(hostEnd)
    remoteEnd.onClose(untrack)
    hostEnd.onClose(untrack)
    try {
      this.host.connect(hostEnd as Parameters<AgentHost['connect']>[0], safeDevice)
    } catch {
      this.logWriter('error', 'hosting', 'hosting_port_bridge_failed')
      untrack()
      remoteEnd.close()
      hostEnd.close()
      return null
    }
    return remoteEnd
  }

  private unbindNativeSync(active: ActiveHosting): void {
    const unbind = active.unbindNative
    active.unbindNative = null
    active.boundPort = null
    if (!unbind) return
    try {
      unbind()
    } catch {
      this.logWriter('error', 'hosting', 'hosting_native_unbind_failed')
    }
  }

  private attachNativeSync(active: ActiveHosting, boundPort: number): void {
    const native = this.options.native
    if (!native) return
    try {
      const unbind = native.attach(active.server.dataLaneRouter)
      if (typeof unbind !== 'function') {
        this.logWriter('error', 'hosting', 'hosting_native_attach_failed')
        return
      }
      active.unbindNative = unbind
      active.boundPort = boundPort
    } catch {
      this.logWriter('error', 'hosting', 'hosting_native_attach_failed')
      active.unbindNative = null
      active.boundPort = null
    }
  }

  private syncNativeAttachment(active: ActiveHosting): void {
    if (this.closed || this.active !== active) {
      this.unbindNativeSync(active)
      return
    }
    const status = active.listener.status
    if (status.state !== 'listening') {
      this.unbindNativeSync(active)
      return
    }
    if (active.unbindNative !== null && active.boundPort === status.port) {
      return
    }
    this.unbindNativeSync(active)
    this.attachNativeSync(active, status.port)
  }

  private async teardownActive(
    current: ActiveHosting,
    reason: 'remote_off' | 'stopping',
  ): Promise<void> {
    this.unbindNativeSync(current)
    const remaining = current.devices
      .list()
      .slice(0, MAX_DEVICES_SHOWN)
      .map((device) => ({
        id: device.id,
        name: sanitizeText(device.name, MAX_LABEL_CHARS) ?? device.id,
        platform: sanitizeText(device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
        online: false,
      }))
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null
    if (this.active === current) {
      this.active = null
    }
    current.pairing.stop()
    current.listener.stop()
    try {
      await current.server.stop(reason)
    } finally {
      for (const port of [...current.openPorts]) {
        port.close()
      }
      current.openPorts.clear()
      this.offDevices = remaining
    }
  }

  private async handleStatus(): Promise<WireHostingSnapshot> {
    if (!this.active) {
      const profile = validateProfileRoot(this.ctx.profile)
      await checkHostingPaths(profile)
      this.plainTextKey = await peekPlainTextKey(profile)
      this.offDevices = await peekStoredDevices(profile, this.logWriter)
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async resolvePort(profile: string, requested?: number): Promise<number> {
    if (requested !== undefined) return requested
    if (this.lastPort !== null) return this.lastPort
    const configured = await readConfiguredDirectPort(profile)
    if (configured !== null) return configured
    const picked = (this.options.pickPort ?? randomDirectPort)()
    if (!isPort(picked) || picked < MIN_OWN_PORT) {
      throw new PreviewError('host_start_failed')
    }
    return picked
  }

  private async handleStart(requestedPort?: number): Promise<WireHostingSnapshot> {
    const profile = validateProfileRoot(this.ctx.profile)
    const port = await this.resolvePort(profile, requestedPort)

    // Reuse the active server when retrying a failed bind on the same port;
    // changing port synchronously unbinds native sharing and tears down the old
    // server so no existing connection or data lane can be reused across ports.
    if (this.active) {
      const current = this.active
      const status = current.listener.status
      if (status.state === 'listening' && current.port === port) {
        this.syncNativeAttachment(current)
        return this.commitSnapshot(this.buildBody(), true)!
      }
      if (current.port !== port) {
        this.unbindNativeSync(current)
        this.suppressEmit = true
        try {
          await this.teardownActive(current, 'stopping')
        } finally {
          this.suppressEmit = false
        }
        if (this.closed) throw new PreviewError('operation_restricted')
      } else {
        this.lastPort = port
        this.suppressEmit = true
        try {
          await current.listener.apply({ enabled: true, port, addresses: [] })
        } finally {
          this.suppressEmit = false
        }
        if (this.closed || this.active !== current) {
          this.unbindNativeSync(current)
          throw new PreviewError('operation_restricted')
        }
        if (current.listener.status.state !== 'listening' && isPairingActive(this.activePairing)) {
          current.pairing.stop()
        }
        this.syncNativeAttachment(current)
        return this.commitSnapshot(this.buildBody(), true)!
      }
    }

    const generation = ++this.generation
    const aborted = (): boolean => this.closed || generation !== this.generation

    await prepareHostingFolder(profile)
    if (aborted()) throw new PreviewError('operation_restricted')

    await assertSupportedDevicesVersion(profile, this.logWriter)
    if (aborted()) throw new PreviewError('operation_restricted')

    installNodeRemoteRuntime()

    const cipher = this.options.cipher ?? liveIdentityCipher
    const loadKey = this.options.loadKey ?? loadIdentity
    let identity: RemoteIdentity
    try {
      identity = await loadKey(profile, cipher)
    } catch (error) {
      this.logWriter('error', 'hosting', 'hosting_identity_failed')
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }
    if (aborted()) throw new PreviewError('operation_restricted')

    try {
      await ensurePrivateIdentityMode(profile)
    } catch (error) {
      this.logWriter('error', 'hosting', 'hosting_identity_failed')
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }
    if (aborted()) throw new PreviewError('operation_restricted')

    let staticKey: Awaited<ReturnType<typeof importKeyPair>>
    let devices: DeviceStore
    let activity: ActivityLog
    let systemName: string
    const uploads = join(profile, ...UPLOADS_DIR)
    try {
      staticKey = await importKeyPair(Buffer.from(identity.privateKey, 'base64'))
      const [loadedDevices, loadedActivity, resolvedSystemName] = await Promise.all([
        DeviceStore.load(profile, this.storageLog, this.now),
        ActivityLog.load(profile, this.storageLog, this.now),
        (this.options.systemName ?? defaultSystemName)().catch(() => ''),
        clearUploads(uploads),
      ])
      devices = loadedDevices
      activity = loadedActivity
      systemName = resolvedSystemName.trim()
    } catch (error) {
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }
    if (aborted()) {
      await Promise.all([devices.flush().catch(() => {}), activity.flush().catch(() => {})])
      throw new PreviewError('operation_restricted')
    }

    const hostName = normalizeDeviceName((this.options.hostName ?? hostname)()) ?? 'Kettu'
    let serverRef: RemoteServer | null = null
    const pairing = new PairingCodes({
      hostKey: staticKey.publicKey,
      addresses: () => serverRef?.addresses ?? [],
      send: (codeId, state) => this.applyPairingState(generation, codeId, state),
      now: this.now,
      ...(this.options.ttlMs !== undefined ? { ttlMs: this.options.ttlMs } : {}),
    })

    const onChanged = (): void => {
      if (this.closed || this.active?.generation !== generation) return
      const current = this.active
      const status = current.listener.status
      if (
        (status.state !== 'listening' || status.addresses.length === 0) &&
        isPairingActive(this.activePairing)
      ) {
        current.pairing.stop()
      }
      if (!this.suppressEmit) {
        this.syncNativeAttachment(current)
      }
      this.emitIfChanged()
    }

    // Inbound sessions only: explicitly disable terminal, admin RPC, relay, discovery,
    // P2P, reverse control, notifications, and mobile device host. Explicit per-session
    // desktop sharing is gated separately via the attached native data-lane router, so
    // direct hosting itself never enables remote desktop RPC permissions.
    const hostPlatform: Platform = this.options.platform ?? process.platform
    const server = new RemoteServer({
      staticKey,
      devices,
      activity,
      pairing,
      host: {
        name: hostName,
        platform: hostPlatform,
        version: this.options.version ?? version,
        ...(systemName ? { systemName } : {}),
      },
      uploads,
      terminal: false,
      reverseHosts: () => false,
      openAgentPort: (device) => this.openAgentPortForDevice(generation, device),
      changed: onChanged,
      log: this.serverLog,
      now: this.now,
      ...(this.options.resumeMs !== undefined ? { resumeMs: this.options.resumeMs } : {}),
    })
    serverRef = server

    const listenerOptions: DirectListenerOptions = {
      server,
      changed: onChanged,
      log: this.listenerLog,
    }
    const listener = this.options.createListener
      ? this.options.createListener(listenerOptions)
      : new DirectListener(listenerOptions)

    const active: ActiveHosting = {
      generation,
      server,
      pairing,
      listener,
      devices,
      activity,
      openPorts: new Set(),
      port,
      boundPort: null,
      unbindNative: null,
    }

    this.plainTextKey = identity.plainText
    this.lastPort = port
    this.active = active
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null

    this.suppressEmit = true
    try {
      await listener.apply({ enabled: true, port, addresses: [] })
    } catch (error) {
      this.suppressEmit = false
      await this.teardownActive(active, 'stopping').catch(() => {})
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    } finally {
      this.suppressEmit = false
    }

    if (aborted() || this.active !== active) {
      await this.teardownActive(active, 'stopping').catch(() => {})
      throw new PreviewError('operation_restricted')
    }

    this.syncNativeAttachment(active)
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleStop(): Promise<WireHostingSnapshot> {
    this.generation++
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null
    if (this.active) {
      this.unbindNativeSync(this.active)
      this.suppressEmit = true
      try {
        await this.teardownActive(this.active, 'remote_off')
      } finally {
        this.clearSecrets()
        this.suppressEmit = false
      }
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleInvite(): Promise<WireHostingSnapshot> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    const status = active.listener.status
    if (status.state !== 'listening') {
      throw new PreviewError('host_start_failed')
    }
    if (status.addresses.length === 0) {
      throw new PreviewError('agent_unavailable')
    }
    const codeId = ++this.nextCodeId
    this.suppressEmit = true
    try {
      active.pairing.open(codeId)
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleCancel(codeId: number): Promise<WireHostingSnapshot> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    if (!this.activePairing || this.activePairing.codeId !== codeId) {
      throw new PreviewError('not_found')
    }
    if (!isPairingActive(this.activePairing)) {
      throw new PreviewError('conflict')
    }
    this.suppressEmit = true
    try {
      active.pairing.close(codeId)
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleAnswer(codeId: number, accept: boolean): Promise<WireHostingSnapshot> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    if (active.listener.status.state !== 'listening') {
      throw new PreviewError('operation_restricted')
    }
    if (!this.activePairing || this.activePairing.codeId !== codeId) {
      throw new PreviewError('not_found')
    }
    if (this.activePairing.state !== 'confirm') {
      throw new PreviewError('conflict')
    }
    const name = this.pendingConfirmName ?? this.activePairing.name ?? 'Device'
    this.suppressEmit = true
    try {
      active.pairing.answer(codeId, { add: accept, name })
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleCopy(codeId: number): Promise<WireHostingCopyResult> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    if (active.listener.status.state !== 'listening') {
      throw new PreviewError('operation_restricted')
    }
    const pending = this.pendingLink
    if (!this.activePairing || this.activePairing.codeId !== codeId) {
      throw new PreviewError('not_found')
    }
    if (this.activePairing.state !== 'waiting' || !pending || pending.codeId !== codeId) {
      throw new PreviewError('conflict')
    }
    if (this.now() >= pending.expiresAt) {
      this.pendingLink = null
      this.activePairing = { codeId, state: 'void', reason: 'expired' }
      this.emitIfChanged()
      throw new PreviewError('conflict')
    }
    if (parsePairingLink(pending.link) === null) {
      this.pendingLink = null
      throw new PreviewError('request_failed')
    }
    return {
      codeId: pending.codeId,
      link: pending.link,
      expiresAt: pending.expiresAt,
    }
  }

  private async handleRevoke(deviceId: string, revision: number): Promise<WireHostingSnapshot> {
    if (this.revision === 0 || revision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (!this.shownDeviceIds.has(deviceId)) {
      throw new PreviewError('not_found')
    }
    const profile = validateProfileRoot(this.ctx.profile)
    await checkHostingPaths(profile)
    await assertSupportedDevicesVersion(profile, this.logWriter)
    if (this.active) {
      const current = this.active
      if (!current.devices.get(deviceId)) {
        throw new PreviewError('conflict')
      }
      this.suppressEmit = true
      let removed: boolean
      try {
        removed = await current.server.removeDevice(deviceId, 'owner')
      } finally {
        this.suppressEmit = false
      }
      if (!removed) throw new PreviewError('conflict')
      await verifyDeviceRemovalPersisted(profile, deviceId, this.logWriter)
      if (this.lastAddedDeviceId === deviceId) {
        this.lastAddedDeviceId = null
        if (this.activePairing?.state === 'added') this.activePairing = null
      }
      return this.commitSnapshot(this.buildBody(), true)!
    }

    const [devices, activity] = await Promise.all([
      DeviceStore.load(profile, this.storageLog, this.now),
      ActivityLog.load(profile, this.storageLog, this.now),
    ])
    if (!devices.get(deviceId)) {
      throw new PreviewError('conflict')
    }
    const removed = await devices.remove(deviceId)
    if (!removed) throw new PreviewError('conflict')
    activity.record(deviceId, { kind: 'removed', by: 'owner' })
    await Promise.all([devices.flush(), activity.flush()])
    await verifyDeviceRemovalPersisted(profile, deviceId, this.logWriter)
    this.offDevices = devices
      .list()
      .slice(0, MAX_DEVICES_SHOWN)
      .map((device) => ({
        id: device.id,
        name: sanitizeText(device.name, MAX_LABEL_CHARS) ?? device.id,
        platform: sanitizeText(device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
        online: false,
      }))
    return this.commitSnapshot(this.buildBody(), true)!
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseRequest(data)
    return this.enqueue(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      try {
        switch (request.action) {
          case 'status':
            return await this.handleStatus()
          case 'start':
            return await this.handleStart(request.port)
          case 'stop':
            return await this.handleStop()
          case 'invite':
            return await this.handleInvite()
          case 'cancel':
            return await this.handleCancel(request.codeId)
          case 'answer':
            return await this.handleAnswer(request.codeId, request.accept)
          case 'revoke':
            return await this.handleRevoke(request.deviceId, request.revision)
          case 'copy':
            return await this.handleCopy(request.codeId)
        }
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    })
  }

  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.generation++
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null
    if (this.active) {
      this.unbindNativeSync(this.active)
      this.active.pairing.stop()
      this.active.listener.stop()
    }
    // Wait for any in-flight serialized command to observe cancellation and settle.
    await this.queue.catch(() => {})
    this.clearSecrets()
    if (this.active) {
      await this.teardownActive(this.active, 'stopping')
    }
  }
}
