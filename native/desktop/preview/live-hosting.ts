// Inbound access starts only on explicit confirmation. Direct and relay connections
// use the same encrypted sessions, device store, approval flow and restricted agent port.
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
import type { DiscoveryRequestEvent } from '@shared/remote/discovery'
import { PAIRING_URL, parsePairingLink, type PairingState } from '@shared/remote/pairing'
import type { DirectAddress } from '@shared/remote/protocol'
import { DEFAULT_SETTINGS, type DirectSettings, type RemotePreventSleep } from '@shared/settings'
import { version } from '../../../package.json'
import type { AgentHost } from '../../../src/agent-host/host'
import type { LogFn } from '../../../src/agent-host/storage'
import { privateFolder } from '../../../src/daemon/key'
import { readJsonFile } from '../../../src/host-services/json-file'
import {
  deleteAccessKeyFor,
  loadIdentity,
  type IdentityCipher,
  type RemoteIdentity,
} from '../../../src/host-services/remote-identity'
import { nodeSystemNameForRun } from '../../../src/host-services/system-name'
import { ActivityLog } from '../../../src/remote-host/activity'
import { DeviceStore } from '../../../src/remote-host/devices'
import { DirectListener, type DirectListenerOptions } from '../../../src/remote-host/direct'
import { DiscoveryRequests } from '../../../src/remote-host/discovery'
import type { checkRelayHere } from '../../../src/remote-host/relay-net'
import { installNodeRemoteRuntime } from '../../../src/remote-host/node-channel'
import { PairingCodes } from '../../../src/remote-host/pairing'
import { RemoteServer } from '../../../src/remote-host/server'
import { clearUploads } from '../../../src/remote-host/uploads'
import { liveIdentityCipher } from './live-identity-cipher'
import type { AccountService } from './live-account'
import {
  HostingRelays,
  idleRelay,
  type HostingRelayOptions,
  type WireHostingRelay,
} from './live-hosting-relay'
import {
  editHostingSettings,
  parseHostingEdit,
  type HostingSettings,
  type HostingEdit,
} from './live-hosting-settings'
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
const ANSWER_KEYS = new Set(['action', 'codeId', 'requestId', 'accept'])
const REVOKE_KEYS = new Set(['action', 'deviceId', 'confirmed', 'revision'])
const COPY_KEYS = new Set(['action', 'codeId'])
const SHORT_KEYS = new Set(['action', 'codeId', 'confirmed'])
const CONFIG_KEYS = new Set(['action', 'confirmed', 'field', 'value', 'slot'])
const DISCOVERY_KEYS = new Set(['action', 'requestId', 'accept'])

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
  kind?: string
  model?: string
  lastConnectedAt?: number
  addedAt?: number
}

export interface WireHostingPairing {
  codeId: number
  requestId?: number
  state: WireHostingPairingState
  linkRevision?: number
  approved?: boolean
  expiresAt?: number
  name?: string
  platform?: string
  kind?: string
  model?: string
  known?: boolean
  code?: string
  reason?: string
}

export interface WireHostingSnapshot {
  revision: number
  enabled: boolean
  name: string
  cloud: boolean
  directEnabled: boolean
  configuredPort?: number
  preventSleep: RemotePreventSleep
  relay: WireHostingRelay
  discovery?: {
    requestId: number
    name: string
    platform: string
    kind: string
    code: string
    deviceConfirmed: boolean
    approved: boolean
    expiresAt: number
  }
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
  linkRevision: number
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
export interface HostingServiceOptions extends HostingRelayOptions {
  shortCodes?: () => Pick<AccountService, 'issuePairingCode' | 'revokePairingCode'>
  settings?: HostingSettings
  prepareSettings?: () => Promise<void>
  checkOwnRelay?: typeof checkRelayHere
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
  | { action: 'configure'; edit: HostingEdit }
  | { action: 'retryRelay' | 'measure' }
  | { action: 'discovery'; requestId: number; accept: boolean }
  | { action: 'start'; port?: number }
  | { action: 'stop' }
  | { action: 'invite' }
  | { action: 'cancel'; codeId: number }
  | { action: 'answer'; codeId: number; requestId: number; accept: boolean }
  | { action: 'revoke'; deviceId: string; revision: number }
  | { action: 'copy' | 'display'; codeId: number }
  | { action: 'shortCode'; codeId: number }

interface ActiveHosting {
  readonly generation: number
  readonly server: RemoteServer
  readonly relays: HostingRelays
  readonly discovery: DiscoveryRequests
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
  linkRevision: number
  hasRelay: boolean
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
    case 'configure':
      checkAllowedKeys(data, CONFIG_KEYS)
      if (
        data.field === 'name' &&
        typeof data.value === 'string' &&
        (hasControlOrSurrogate(data.value) || hasSensitiveMarker(data.value))
      )
        throw new PreviewError('invalid_request')
      return { action: 'configure', edit: parseHostingEdit(data) }
    case 'measure':
    case 'retryRelay':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: data.action }
    case 'discovery':
      checkAllowedKeys(data, DISCOVERY_KEYS)
      if (typeof data.accept !== 'boolean') throw new PreviewError('invalid_request')
      return {
        action: 'discovery',
        requestId: requirePositiveInt(data.requestId),
        accept: data.accept,
      }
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
        requestId: requirePositiveInt(data.requestId),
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
    case 'shortCode':
      checkAllowedKeys(data, SHORT_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return { action: 'shortCode', codeId: requirePositiveInt(data.codeId) }
    case 'display':
    case 'copy':
      checkAllowedKeys(data, COPY_KEYS)
      return { action: data.action, codeId: requirePositiveInt(data.codeId) }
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

async function checkRelayFiles(profile: string): Promise<void> {
  await checkProfilePath(join(profile, 'remote'), true)
  for (const name of [
    'relay-key',
    'relay-access-key',
    'relay-regions',
    'relay-preferences',
    'relay-stats',
  ]) {
    const file = join(profile, 'remote', name + '.json')
    await checkProfilePath(file)
    await checkProfilePath(file + '.tmp')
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
      ...deviceDetails(raw),
    })
    if (out.length >= MAX_DEVICES_SHOWN) break
  }
  return out
}

function deviceDetails(raw: {
  kind?: unknown
  model?: unknown
  lastConnectedAt?: unknown
  addedAt?: unknown
}) {
  const kind = sanitizeText(raw.kind, MAX_PLATFORM_CHARS)
  const model = sanitizeText(raw.model, MAX_LABEL_CHARS)
  const validTime = (v: unknown): v is number =>
    typeof v === 'number' && Number.isSafeInteger(v) && v > 0
  return {
    ...(kind ? { kind } : {}),
    ...(model ? { model } : {}),
    ...(validTime(raw.lastConnectedAt) ? { lastConnectedAt: raw.lastConnectedAt } : {}),
    ...(validTime(raw.addedAt) ? { addedAt: raw.addedAt } : {}),
  }
}

function projectDevice(device: PairedDevice, onlineIds: ReadonlySet<string>): WireHostingDevice {
  return {
    id: device.id,
    name: sanitizeText(device.name, MAX_LABEL_CHARS) ?? device.id,
    platform: sanitizeText(device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
    online: onlineIds.has(device.id),
    ...deviceDetails(device),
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
  private nextRequestId = 0
  private discovery?: WireHostingSnapshot['discovery']
  private unsubscribeCloud?: () => void
  private lastPort: number | null = null
  private plainTextKey = false
  private offDevices: WireHostingDevice[] = []
  private activePairing: WireHostingPairing | null = null
  private lastAddedDeviceId: string | null = null
  private pendingLink: PendingInviteLink | null = null
  private linkRevision = 0
  private short?: { codeId: number; code: string; expiresAt: number; revoke(): Promise<void> }
  private minting?: AbortController
  private readonly revocations = new Set<Promise<void>>()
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
    this.unsubscribeCloud = options.settings?.onCloudChange?.((enabled) => {
      const current = this.active
      if (!enabled) {
        current?.pairing.stop()
        current?.relays.cloudDisabled()
      } else if (current) {
        void this.enqueue(async () => {
          if (!this.closed && current === this.active && this.ctx.cloud() && this.remote.relay)
            await current.relays.apply(this.remote)
        }).catch(() => this.logWriter('error', 'hosting', 'hosting_server_error'))
      }
      this.emitIfChanged()
    })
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
    this.clearShortCode()
    this.pendingLink = null
    this.pendingConfirmName = null
  }

  private clearShortCode(): void {
    this.minting?.abort()
    this.minting = undefined
    const short = this.short
    this.short = undefined
    if (short && this.ctx.cloud()) {
      const task = short
        .revoke()
        .catch(() => this.logWriter('warn', 'hosting', 'hosting_server_warn'))
        .finally(() => this.revocations.delete(task))
      this.revocations.add(task)
    }
  }

  private async issueShortCode(codeId: number) {
    if (!this.ctx.cloud() || !this.options.shortCodes)
      throw new PreviewError('operation_restricted')
    if (this.minting) throw new PreviewError('session_busy')
    const pending = this.pendingLink
    if (!pending || pending.codeId !== codeId || this.now() >= pending.expiresAt)
      throw new PreviewError('conflict')
    if (this.short && this.short.codeId === codeId && this.short.expiresAt > this.now()) {
      return { codeId, code: this.short.code, expiresAt: this.short.expiresAt }
    }
    const controller = new AbortController()
    this.minting = controller
    try {
      const account = this.options.shortCodes()
      const result = await account.issuePairingCode(
        pending.link,
        pending.expiresAt,
        controller.signal,
      )
      if (!result) throw new PreviewError('request_failed')
      const expiresAt = Math.min(result.expiresAt, pending.expiresAt)
      if (
        controller.signal.aborted ||
        this.closed ||
        this.pendingLink !== pending ||
        !this.ctx.cloud() ||
        !Number.isSafeInteger(expiresAt) ||
        expiresAt <= this.now()
      ) {
        if (this.ctx.cloud()) await account.revokePairingCode(result.code)
        throw new PreviewError('conflict')
      }
      this.short = {
        codeId,
        code: result.code,
        expiresAt,
        revoke: () => account.revokePairingCode(result.code),
      }
      return { codeId, code: result.code, expiresAt }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      if (this.minting === controller) this.minting = undefined
    }
  }

  private get remote() {
    return this.options.settings?.snapshot().remote ?? DEFAULT_SETTINGS.remote
  }

  private get computerName(): string {
    return this.remote.name ?? normalizeDeviceName((this.options.hostName ?? hostname)()) ?? 'Kettu'
  }

  private buildBody(): SnapshotBody {
    const active = this.active
    const direct = active?.listener.status
    const remote = this.remote
    const port = remote.direct.port ?? this.lastPort
    const online = new Set(active?.server.online())
    return {
      enabled: active !== null,
      name: this.computerName,
      directEnabled: remote.direct.enabled,
      ...(port !== null ? { configuredPort: port } : {}),
      preventSleep: remote.preventSleep,
      cloud: this.ctx.cloud(),
      relay: active?.relays.snapshot() ?? idleRelay(remote),
      ...(active && this.discovery ? { discovery: { ...this.discovery } } : {}),
      state: direct?.state ?? 'off',
      ...(direct && direct.state !== 'off' ? { port: direct.port } : {}),
      ...(direct?.state === 'failed' ? { reason: direct.reason } : {}),
      plainTextKey: this.plainTextKey || !!active?.relays.plainTextKey,
      addresses: direct?.state === 'listening' ? projectAddresses(direct.addresses) : [],
      devices: active
        ? active.devices
            .list()
            .slice(0, MAX_DEVICES_SHOWN)
            .map((device) => projectDevice(device, online))
        : this.offDevices.map((device) => ({ ...device, online: false })),
      pairing: this.activePairing ? { ...this.activePairing } : null,
    }
  }

  private applyDiscovery(generation: number, event: DiscoveryRequestEvent): void {
    if (this.closed || this.active?.generation !== generation) return
    const { request } = event
    if (request.state === 'closed') {
      this.discovery = undefined
    } else {
      this.discovery = {
        requestId: this.discovery?.requestId ?? ++this.nextRequestId,
        name: sanitizeText(request.device.name, MAX_LABEL_CHARS) ?? 'Device',
        platform: sanitizeText(request.device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
        kind: sanitizeText(request.device.kind, MAX_PLATFORM_CHARS) ?? 'unknown',
        deviceConfirmed: request.deviceConfirmed,
        expiresAt: request.expiresAt,
        approved: false,
        code: request.code,
      }
    }
    this.emitIfChanged()
  }

  private answerDiscovery(requestId: number, accept: boolean): WireHostingSnapshot {
    const active = this.active
    const pending = active?.discovery.pending()
    const shown = this.discovery
    if (
      !active ||
      !pending ||
      !shown ||
      shown.requestId !== requestId ||
      shown.expiresAt <= this.now() ||
      pending.request.state !== 'confirm' ||
      pending.request.code !== shown.code ||
      !active.discovery.answer(
        pending.requestId,
        accept,
        normalizeDeviceName(shown.name) ?? 'Device',
      )
    ) {
      throw new PreviewError('conflict')
    }
    if (accept && this.discovery) this.discovery.approved = true
    return this.commitSnapshot(this.buildBody(), true)!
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
    this.clearShortCode()
    switch (state.state) {
      case 'waiting':
        this.pendingLink = {
          codeId,
          linkRevision: ++this.linkRevision,
          hasRelay: !!this.active.relays.payload(true),
          link: state.link,
          expiresAt: state.expiresAt,
        }
        this.pendingConfirmName = null
        this.lastAddedDeviceId = null
        this.activePairing = {
          codeId,
          state: 'waiting',
          linkRevision: this.pendingLink.linkRevision,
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
          // A disconnect can release this same invite for a different handshake.
          // Bind the owner's answer to the exact question on their screen.
          requestId: ++this.nextRequestId,
          name: sanitizeText(state.device.name, MAX_LABEL_CHARS) ?? 'Device',
          ...deviceDetails(state.device),
          known: state.device.known,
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

  private attachNativeSync(active: ActiveHosting, boundPort: number | null): void {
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
    const directPort = status.state === 'listening' ? status.port : null
    if (directPort === null && !active.relays.canShareDesktop) {
      this.unbindNativeSync(active)
      return
    }
    if (active.unbindNative !== null && active.boundPort === directPort) {
      return
    }
    this.unbindNativeSync(active)
    this.attachNativeSync(active, directPort)
  }

  private async teardownActive(
    current: ActiveHosting,
    reason: 'remote_off' | 'stopping',
  ): Promise<void> {
    this.unbindNativeSync(current)
    this.discovery = undefined
    const stopping = current.relays.stop()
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
      this.offDevices = current.devices
        .list()
        .slice(0, MAX_DEVICES_SHOWN)
        .map((device) => projectDevice(device, new Set()))
      await stopping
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
    if (this.remote.direct.port !== null) return this.remote.direct.port
    if (this.lastPort !== null) return this.lastPort
    const configured = await readConfiguredDirectPort(profile)
    if (configured !== null) return configured
    const picked = (this.options.pickPort ?? randomDirectPort)()
    if (!isPort(picked) || picked < MIN_OWN_PORT) {
      throw new PreviewError('host_start_failed')
    }
    return picked
  }

  private async saveEdit(edit: HostingEdit): Promise<void> {
    const { settings, cipher, checkOwnRelay } = this.options
    if (!settings) throw new PreviewError('operation_restricted')
    const profile = validateProfileRoot(this.ctx.profile)
    await editHostingSettings(
      settings,
      edit,
      profile,
      cipher ?? liveIdentityCipher,
      () => checkRelayFiles(profile),
      () => this.closed,
      checkOwnRelay,
    )
  }

  private async handleConfigure(edit: HostingEdit): Promise<WireHostingSnapshot> {
    const current = this.active
    if (edit.field === 'addRelay') await prepareHostingFolder(this.ctx.profile)
    await this.saveEdit(edit)
    try {
      if (this.closed) throw new PreviewError('session_closed')
      if (edit.field === 'port') this.lastPort = edit.value
      if (current) {
        if (edit.field === 'port' && current.port !== edit.value) {
          return this.handleStart(edit.value)
        }
        if (edit.field === 'name') current.server.setHostName(this.computerName)
        if (['pool', 'direct', 'move', 'addRelay', 'removeRelay'].includes(edit.field)) {
          current.pairing.stop()
        }
        if (edit.field === 'direct') {
          if (!edit.value) this.unbindNativeSync(current)
          await current.listener.apply({ ...this.remote.direct, port: current.port })
          this.syncNativeAttachment(current)
        }
        if (edit.field !== 'preventSleep' && edit.field !== 'direct' && edit.field !== 'port') {
          await current.relays.apply(this.remote)
        }
      }
    } finally {
      if (edit.field === 'removeRelay') {
        // Retire the live route before purging its key. Even a locked credential
        // store must not leave a deleted relay accepting new connections.
        const profile = validateProfileRoot(this.ctx.profile)
        await checkRelayFiles(profile)
        await deleteAccessKeyFor(profile, this.options.cipher ?? liveIdentityCipher, edit.value)
      }
    }
    return this.commitSnapshot(this.buildBody(), true)!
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
          await current.listener.apply({ ...this.remote.direct, port })
        } finally {
          this.suppressEmit = false
        }
        if (this.closed || this.active !== current) {
          this.unbindNativeSync(current)
          throw new PreviewError('operation_restricted')
        }
        if (
          current.listener.status.state !== 'listening' &&
          !current.relays.connected &&
          isPairingActive(this.activePairing)
        ) {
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

    const hostName = this.computerName
    const discovery = new DiscoveryRequests({
      send: (event) => this.applyDiscovery(generation, event),
      now: this.now,
    })
    let serverRef: RemoteServer | null = null
    const pairing = new PairingCodes({
      hostKey: staticKey.publicKey,
      addresses: () => serverRef?.addresses ?? [],
      relay: () => relays.payload(true),
      send: (codeId, state) => this.applyPairingState(generation, codeId, state),
      now: this.now,
      ...(this.options.ttlMs !== undefined ? { ttlMs: this.options.ttlMs } : {}),
    })

    const onChanged = (): void => {
      if (this.closed || this.active?.generation !== generation) return
      const current = this.active
      const status = current.listener.status
      // Do not delay local pairing while waiting for account authorization.
      // Once granted, replace the displayed route without extending its lifetime.
      if (this.pendingLink && !this.pendingLink.hasRelay && current.relays.payload(true)) {
        current.pairing.refreshLink()
      }
      if (
        (status.state !== 'listening' || status.addresses.length === 0) &&
        !current.relays.payload() &&
        isPairingActive(this.activePairing)
      ) {
        current.pairing.stop()
      }
      if (!this.suppressEmit) {
        this.syncNativeAttachment(current)
      }
      this.emitIfChanged()
    }

    // Sharing still requires its own explicit approval. The remote desktop service
    // checks each lane's actual transport and refuses main and community relays.
    const hostPlatform: Platform = this.options.platform ?? process.platform
    const server = new RemoteServer({
      staticKey,
      devices,
      activity,
      pairing,
      discovery,
      account: () => relays.accountId,
      clientId: () => relays.clientId,
      relay: () => relays.payload(),
      relayId: () => relays.relayId,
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
    const relays: HostingRelays = new HostingRelays(server, {
      ...this.options,
      profile,
      cipher,
      remote: this.remote,
      now: this.now,
      cloud: () => this.ctx.cloud(),
      locale: () => this.ctx.locale(),
      changed: onChanged,
      checkFiles: () => checkRelayFiles(profile),
    })
    server.options.regions = relays.regionBridge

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
      relays,
      discovery,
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
      await listener.apply({ ...this.remote.direct, port })
      if (this.options.settings && this.remote.direct.port !== port) {
        await this.saveEdit({ field: 'port', value: port })
      }
      if (!aborted()) await relays.apply(this.remote)
      if (!aborted()) server.startSweeping()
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
    if (!active.relays.connected) {
      if (status.state !== 'listening') throw new PreviewError('host_start_failed')
      if (status.addresses.length === 0) throw new PreviewError('agent_unavailable')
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

  private async handleAnswer(
    codeId: number,
    requestId: number,
    accept: boolean,
  ): Promise<WireHostingSnapshot> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    if (active.listener.status.state !== 'listening' && !active.relays.payload()) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.activePairing || this.activePairing.codeId !== codeId) {
      throw new PreviewError('not_found')
    }
    if (
      this.activePairing.state !== 'confirm' ||
      this.activePairing.requestId !== requestId ||
      this.activePairing.approved
    ) {
      throw new PreviewError('conflict')
    }
    if (accept && !this.activePairing.code) throw new PreviewError('operation_restricted')
    const name = this.pendingConfirmName ?? this.activePairing.name ?? 'Device'
    this.suppressEmit = true
    try {
      active.pairing.answer(codeId, { add: accept, name })
      if (accept) this.activePairing.approved = true
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleCopy(codeId: number): Promise<WireHostingCopyResult> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    if (active.listener.status.state !== 'listening' && !active.relays.payload()) {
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
      this.clearSecrets()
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
      linkRevision: pending.linkRevision,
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
      .map((device) => projectDevice(device, new Set()))
    return this.commitSnapshot(this.buildBody(), true)!
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseRequest(data)
    // Generating a short code is optional and may be cancelled while the request is in flight.
    if (request.action === 'shortCode') return this.issueShortCode(request.codeId)
    return this.enqueue(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      try {
        // The live host binds settings after CLI detection. Do not open a
        // listener or import a relay key until its settings can be committed.
        if (request.action === 'start' || request.action === 'configure') {
          await this.options.prepareSettings?.()
          if (this.closed) throw new PreviewError('operation_restricted')
        }
        switch (request.action) {
          case 'status':
            return await this.handleStatus()
          case 'configure':
            return await this.handleConfigure(request.edit)
          case 'discovery':
            return this.answerDiscovery(request.requestId, request.accept)
          case 'retryRelay':
          case 'measure':
            if (!this.active) throw new PreviewError('session_not_started')
            if (request.action === 'retryRelay') await this.active.relays.apply(this.remote, true)
            else this.active.relays.measure()
            return this.commitSnapshot(this.buildBody(), true)!
          case 'start':
            return await this.handleStart(request.port)
          case 'stop':
            return await this.handleStop()
          case 'invite':
            return await this.handleInvite()
          case 'cancel':
            return await this.handleCancel(request.codeId)
          case 'answer':
            return await this.handleAnswer(request.codeId, request.requestId, request.accept)
          case 'revoke':
            return await this.handleRevoke(request.deviceId, request.revision)
          case 'display':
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
    this.unsubscribeCloud?.()
    this.generation++
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null
    if (this.active) {
      this.unbindNativeSync(this.active)
      this.active.pairing.stop()
      this.active.listener.stop()
    }
    // Stop accepting relayed devices immediately, even when a serialized
    // settings change is still awaiting a self-hosted relay probe.
    try {
      await this.active?.relays.stop()
    } finally {
      // A failed region-cache flush must not strand the server or its ports.
      await this.queue
      this.clearSecrets()
      try {
        if (this.active) await this.teardownActive(this.active, 'stopping')
      } finally {
        await Promise.all(this.revocations)
      }
    }
  }
}
