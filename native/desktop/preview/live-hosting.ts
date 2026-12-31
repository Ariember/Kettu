// Inbound access starts only on explicit confirmation. Direct and relay connections
// use the same encrypted sessions, device store, approval flow and restricted agent port.
import { createHash, randomInt } from 'node:crypto'
import { chmod, lstat, mkdir, stat } from 'node:fs/promises'
import type { Socket } from 'node:net'
import { hostname, networkInterfaces } from 'node:os'
import { basename, isAbsolute, join } from 'node:path'
import process from 'node:process'
import { isDeepStrictEqual } from 'node:util'
import { MessageChannel, type MessagePort } from 'node:worker_threads'
import type { DirectStatus, DirectUnavailable } from '@shared/host-control'
import { redactLogText, writeLog, type LogLevel } from '@shared/log/process-log'
import type { Platform } from '@shared/platform'
import type { AdminStorage } from '../../../src/host-services/host-admin'
import type { PortChannel } from '@shared/port-channel'
import { addressText, isPort, MIN_OWN_PORT } from '@shared/remote/address'
import {
  DEVICE_ID,
  normalizeDeviceName,
  otherAccount,
  parsePortDevice,
  type PairedDevice,
  type PortDevice,
} from '@shared/remote/device'
import type { DirectListen, ListenChoice } from '@shared/remote/listen'
import { importKeyPair } from '@shared/remote/noise'
import type { DeviceSessionReport, SessionPath } from '@shared/remote/sessions'
import type { HostingData, WireHostingData } from './live-hosting-data'
import { HostingWeb } from './live-hosting-web'
import type { DiscoveryRequestEvent } from '@shared/remote/discovery'
import {
  HOSTED_WEB_URL,
  PAIRING_URL,
  parsePairingLink,
  type PairingState,
} from '@shared/remote/pairing'
import { browserLinks } from '@shared/remote/pair-links'
import type { DirectAddress } from '@shared/remote/protocol'
import { PUSH_URL } from '@shared/remote/push'
import type { RemoteStatus } from '@shared/remote/status'
import {
  DEFAULT_SETTINGS,
  type DirectSettings,
  type RemotePreventSleep,
  type SettingsFile,
} from '@shared/settings'
import { version } from '../../../package.json'
import type { AgentHost } from '../../../src/agent-host/host'
import type { LogFn } from '../../../src/agent-host/storage'
import { privateFolder } from '../../../src/daemon/key'
import { readJsonFile } from '../../../src/host-services/json-file'
import {
  deleteAccessKeyFor,
  loadAccessKeys,
  saveAccessKeys,
  loadIdentity,
  newIdentity,
  newRelayKey,
  type IdentityCipher,
  type RemoteIdentity,
} from '../../../src/host-services/remote-identity'
import {
  mergeSettings,
  withAddedOwnRelay,
  withRelayMode,
  withRelayOrder,
  withUpdatedOwnRelay,
  withoutOwnRelay,
} from '../../../src/host-services/settings-schema'
import { nodeSystemNameForRun } from '../../../src/host-services/system-name'
import type { ActivityLog } from '../../../src/remote-host/activity'
import { listenChoices, type Interfaces } from '../../../src/remote-host/addresses'
import type { DeviceStore } from '../../../src/remote-host/devices'
import type { DirectListenerOptions } from '../../../src/remote-host/direct'
import type { DiscoveryRequests } from '../../../src/remote-host/discovery'
import type { DeviceNotifications } from '../../../src/remote-host/notifications'
import { checkRelayHere } from '../../../src/remote-host/relay-net'
import type { PairingCodes } from '../../../src/remote-host/pairing'
import type { RemoteServer } from '../../../src/remote-host/server'
import { liveIdentityCipher } from './live-identity-cipher'
import type { AccountService } from './live-account'
import type { HostingAdminBridge } from './live-hosting-admin'
import {
  parseHostingPresenceRequest,
  type HostingNotificationFeed,
} from './live-hosting-notifications'
import { idleRelay } from './live-hosting-status'
import type { HostingRelays, HostingRelayOptions, WireHostingRelay } from './live-hosting-relay'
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
const COPY_KEYS = new Set(['action', 'codeId', 'browserIndex', 'linkRevision'])
const SHORT_KEYS = new Set(['action', 'codeId', 'confirmed'])
const CONFIG_KEYS = new Set(['action', 'confirmed', 'field', 'value', 'slot', 'revision'])
const DISCONNECT_KEYS = new Set(['action', 'revision', 'confirmed'])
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
  | 'hosting_resume_failed'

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
export type WireHostingFailureReason = 'port_in_use' | 'not_permitted' | 'address_missing' | 'other'
export type WireHostingPairingState = 'waiting' | 'confirm' | 'added' | 'void'

export interface WireHostingDevice {
  id: string
  name: string
  platform: string
  online: boolean
  otherAccount?: boolean
  kind?: string
  model?: string
  lastConnectedAt?: number
  addedAt?: number
}

interface StoredOffDevice {
  device: WireHostingDevice
  account: string | null
}

export interface WireHostingSession {
  device: string
  via: DeviceSessionReport['via']
  relay?: string
  address?: string
  rtt: number | null
  since: number
  bytesIn: number
  bytesOut: number
  standby?: SessionPath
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
  named: boolean
  cloud: boolean
  directEnabled: boolean
  webAvailable: boolean
  webEnabled: boolean
  webError: boolean
  webPushReady: boolean
  allowUserForwards: boolean
  allowLanForwards: boolean
  inboxConfirm: boolean
  inboxMinFree: number
  inboxCustomDir: boolean
  data?: WireHostingData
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
  ownAddresses?: string[]
  listen?: DirectListen
  listenOn?: string[]
  unavailable?: DirectUnavailable[]
  sessions?: WireHostingSession[]
  devices: WireHostingDevice[]
  pairing: WireHostingPairing | null
}

export interface WireHostingCopyResult {
  codeId: number
  linkRevision: number
  link: string
  expiresAt: number
  browserIndex?: number
  browsers?: PairBrowser[]
}

interface PairBrowser {
  kind: 'direct' | 'hosted' | 'relay'
  label: string
  origin: string
}

export interface HostingDirectListener {
  readonly status: DirectStatus
  apply(settings: DirectSettings | undefined): Promise<void>
  stop(): void
  acceptDesktopSocket?(socket: Socket, peer: string, local: string, port: number): boolean
  readonly hasPendingWork?: boolean
}

export interface HostingNativeBridge {
  attach(router: RemoteServer['dataLaneRouter']): () => void
}

/** Optional runtime native bridge (`native`) and dependency overrides for isolated unit tests. */
export interface HostingServiceOptions extends HostingRelayOptions {
  webRoot?: string
  notificationFeed?: HostingNotificationFeed
  pushUrl?: string
  pushFetch?: typeof fetch
  pushMergeMs?: number
  allowWebRemoteAdmin?: boolean
  remotePair?: boolean
  storage?: AdminStorage | null
  onOwnRelaysChanged?: () => void
  syncRelay?: Pick<import('./live-sync-relay').LiveSyncRelay, 'attach'>
  probeListeningPorts?: import('../../../src/remote-host/user-forwards').ProbeListeningPortsFn
  shortCodes?: () => Pick<AccountService, 'issuePairingCode' | 'revokePairingCode'>
  settings?: HostingSettings
  prepareSettings?: () => Promise<void>
  checkOwnRelay?: typeof checkRelayHere
  cipher?: IdentityCipher
  loadKey?: (userDataPath: string, cipher: IdentityCipher) => Promise<RemoteIdentity>
  createListener?: (options: DirectListenerOptions) => HostingDirectListener
  writeLog?: HostingLogWriter
  pickPort?: () => number
  interfaces?: () => Interfaces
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
  | { action: 'configure'; edit: HostingEdit; revision?: number }
  | { action: 'retryRelay' | 'measure' | 'refreshPorts' | 'listenChoices' }
  | { action: 'discovery'; requestId: number; accept: boolean }
  | { action: 'answerInbox'; requestId: number; accept: boolean }
  | { action: 'disconnectForwards'; revision: number }
  | { action: 'disconnectDevice'; deviceId: string; revision: number }
  | { action: 'start'; port?: number }
  | { action: 'stop' }
  | { action: 'invite' }
  | { action: 'cancel'; codeId: number }
  | { action: 'answer'; codeId: number; requestId: number; accept: boolean }
  | { action: 'revoke'; deviceId: string; revision: number }
  | { action: 'renameDevice'; deviceId: string; revision: number; name: string }
  | { action: 'deviceActivity'; deviceId: string }
  | { action: 'reset'; revision: number }
  | { action: 'directWeb'; enabled: boolean; revision: number }
  | { action: 'copy' | 'display'; codeId: number; browserIndex?: number; linkRevision?: number }
  | { action: 'shortCode'; codeId: number }
  | { action: 'presence'; present: boolean }

interface ActiveHosting {
  readonly generation: number
  readonly hostId: string
  readonly server: RemoteServer
  data: HostingData | null
  notifications: DeviceNotifications | null
  detachNotifications: (() => void) | null
  admin: HostingAdminBridge | null
  readonly remotePairCodes: Map<number, (pairing: PairingState) => void>
  detachSync?: () => void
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
  ready: boolean
}

interface PendingInviteLink {
  codeId: number
  linkRevision: number
  hasRelay: boolean
  link: string
  expiresAt: number
  browsers: Array<PairBrowser & { link: string }>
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
      return {
        action: 'configure',
        edit: parseHostingEdit(data),
        ...('revision' in data ? { revision: requirePositiveInt(data.revision) } : {}),
      }
    case 'measure':
    case 'retryRelay':
    case 'refreshPorts':
    case 'listenChoices':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: data.action }
    case 'disconnectForwards':
      checkAllowedKeys(data, DISCONNECT_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return { action: data.action, revision: requirePositiveInt(data.revision) }
    case 'disconnectDevice':
      checkAllowedKeys(data, REVOKE_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'disconnectDevice',
        deviceId: parseDeviceIdParam(data.deviceId),
        revision: requirePositiveInt(data.revision),
      }
    case 'answerInbox':
    case 'discovery':
      checkAllowedKeys(data, DISCOVERY_KEYS)
      if (typeof data.accept !== 'boolean') throw new PreviewError('invalid_request')
      return {
        action: data.action,
        requestId: requirePositiveInt(data.requestId),
        accept: data.accept,
      }
    case 'status':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'status' }
    case 'presence':
      return { action: 'presence', present: parseHostingPresenceRequest(data) }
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
    case 'directWeb':
      checkAllowedKeys(data, new Set(['action', 'enabled', 'confirmed', 'revision']))
      if (data.confirmed !== true || typeof data.enabled !== 'boolean')
        throw new PreviewError('invalid_request')
      return {
        action: 'directWeb',
        enabled: data.enabled,
        revision: requirePositiveInt(data.revision),
      }
    case 'reset':
      checkAllowedKeys(data, DISCONNECT_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return { action: 'reset', revision: requirePositiveInt(data.revision) }
    case 'deviceActivity':
      checkAllowedKeys(data, new Set(['action', 'deviceId']))
      return { action: 'deviceActivity', deviceId: parseDeviceIdParam(data.deviceId) }
    case 'renameDevice': {
      checkAllowedKeys(data, new Set(['action', 'deviceId', 'name', 'revision']))
      const name = normalizeDeviceName(data.name)
      if (
        !name ||
        typeof data.name !== 'string' ||
        name !== data.name.trim() ||
        hasControlOrSurrogate(data.name) ||
        hasSensitiveMarker(name)
      )
        throw new PreviewError('invalid_request')
      return {
        action: 'renameDevice',
        deviceId: parseDeviceIdParam(data.deviceId),
        name,
        revision: requirePositiveInt(data.revision),
      }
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
      if (data.browserIndex !== undefined || data.linkRevision !== undefined) {
        if (
          typeof data.browserIndex !== 'number' ||
          !Number.isSafeInteger(data.browserIndex) ||
          data.browserIndex < 0
        )
          throw new PreviewError('invalid_request')
        return {
          action: data.action,
          codeId: requirePositiveInt(data.codeId),
          browserIndex: data.browserIndex,
          linkRevision: requirePositiveInt(data.linkRevision),
        }
      }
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
): Promise<StoredOffDevice[]> {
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
  const out: StoredOffDevice[] = []
  for (const raw of read.value.devices) {
    if (!isRecord(raw) || typeof raw.id !== 'string' || !DEVICE_ID.test(raw.id)) continue
    if (seen.has(raw.id)) continue
    seen.add(raw.id)
    out.push({
      device: {
        id: raw.id,
        name: sanitizeText(raw.name, MAX_LABEL_CHARS) ?? raw.id,
        platform: sanitizeText(raw.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
        online: false,
        ...deviceDetails(raw),
      },
      account: typeof raw.account === 'string' && raw.account.length > 0 ? raw.account : null,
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

function projectDevice(
  device: PairedDevice,
  onlineIds: ReadonlySet<string>,
  hostAccount: string | null = null,
): WireHostingDevice {
  return {
    id: device.id,
    name: sanitizeText(device.name, MAX_LABEL_CHARS) ?? device.id,
    platform: sanitizeText(device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
    online: onlineIds.has(device.id),
    ...(otherAccount(device, hostAccount) ? { otherAccount: true } : {}),
    ...deviceDetails(device),
  }
}

function toStoredOffDevice(device: PairedDevice): StoredOffDevice {
  return {
    device: projectDevice(device, new Set(), null),
    account: device.account,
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

function projectSessionPath(path: SessionPath): SessionPath {
  const relay = path.relay ? sanitizeText(path.relay, MAX_ADDRESS_CHARS) : null
  return {
    via: path.via,
    ...(relay ? { relay } : {}),
  }
}

function projectSessions(reports: readonly DeviceSessionReport[]): WireHostingSession[] {
  const out: WireHostingSession[] = []
  for (const report of reports) {
    if (!DEVICE_ID.test(report.device)) continue
    const relay = report.relay ? sanitizeText(report.relay, MAX_ADDRESS_CHARS) : null
    const address = report.address ? sanitizeText(report.address, MAX_ADDRESS_CHARS) : null
    out.push({
      device: report.device,
      via: report.via,
      ...(relay ? { relay } : {}),
      ...(address ? { address } : {}),
      rtt: report.rtt,
      since: report.since,
      bytesIn: report.bytesIn,
      bytesOut: report.bytesOut,
      ...(report.standby ? { standby: projectSessionPath(report.standby) } : {}),
    })
    if (out.length >= MAX_DEVICES_SHOWN) break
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

type HostingRuntime = typeof import('./live-hosting-runtime')

export class HostingService {
  private closed = false
  private closingPromise: Promise<void> | null = null
  private queue: Promise<void> = Promise.resolve()
  private pendingOps = 0
  private generation = 0
  private active: ActiveHosting | null = null
  private revision = 0
  private nextCodeId = 0
  private nextRequestId = 0
  // The server restarts its sequence on each launch. Keep the UI id unique across restarts.
  private discovery?: { serverId: number; shown: NonNullable<WireHostingSnapshot['discovery']> }
  private unsubscribeCloud?: () => void
  private lastPort: number | null = null
  private plainTextKey = false
  private offDevices: StoredOffDevice[] = []
  private activePairing: WireHostingPairing | null = null
  private lastAddedDeviceId: string | null = null
  private pendingLink: PendingInviteLink | null = null
  private linkRevision = 0
  private short?: { codeId: number; code: string; expiresAt: number; revoke(): Promise<void> }
  private minting?: AbortController
  private readonly revocations = new Set<Promise<void>>()
  private pendingConfirmName: string | null = null
  private pendingConfirmAttempt: string | null = null
  private suppressEmit = false
  private lastBody: SnapshotBody | null = null
  private shownDeviceIds = new Set<string>()
  private readonly now: () => number
  private readonly logWriter: HostingLogWriter
  private readonly storageLog: LogFn
  private readonly listenerLog: LogFn
  private readonly web: HostingWeb
  private readonly serverLog: LogFn

  constructor(
    private readonly ctx: ServiceContext,
    private readonly host: Pick<AgentHost, 'connect'>,
    private readonly options: HostingServiceOptions = {},
  ) {
    this.now = options.now ?? Date.now
    this.web = new HostingWeb(ctx.profile, options.webRoot)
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

  // Remote access stays on across launches, as in the desktop app: the switch
  // writes `remote.enabled` and the next launch resumes hosting from it.
  private async persistEnabled(on: boolean): Promise<void> {
    const settings = this.options.settings
    if (!settings || settings.snapshot().remote.enabled === on) return
    await settings.mutate((current) => ({ ...current, remote: { ...current.remote, enabled: on } }))
  }

  /** Starts hosting at launch when remote access was left on. */
  resume(preferredPort?: number): Promise<void> {
    const preferred =
      isPort(preferredPort) && preferredPort >= MIN_OWN_PORT ? preferredPort : undefined
    return this.enqueue(async () => {
      if (this.closed || this.active || !this.options.settings) return
      await this.options.prepareSettings?.()
      if (this.closed || this.active || !this.remote.enabled) return
      try {
        await this.handleStart(undefined, preferred)
      } catch {
        this.logWriter('error', 'hosting', 'hosting_resume_failed')
      }
    })
  }

  /** Accepts a dormant direct peer socket handed off by the desktop broker over loopback. */
  acceptDesktopSocket(socket: Socket, peer: string, local: string, port: number): void {
    if (!socket || typeof socket.destroy !== 'function') return
    socket.on('error', () => {})
    if (socket.destroyed) return
    const active = this.active
    if (!active?.ready || this.closed || this.closingPromise) return void socket.destroy()
    if (active.generation !== this.generation || !this.remote.direct.enabled) {
      return void socket.destroy()
    }
    const status = active.listener.status
    const accept = active.listener.acceptDesktopSocket
    if (status.state !== 'listening' || !isPort(port) || active.port !== port) {
      return void socket.destroy()
    }
    if (status.port !== port || typeof accept !== 'function') return void socket.destroy()
    try {
      if (!accept.call(active.listener, socket, peer, local, port)) socket.destroy()
    } catch {
      socket.destroy()
    }
  }

  /** True only when hosting is disabled or active direct-only with no live hosting work. */
  canSleep(): boolean {
    if (this.closed || this.closingPromise || this.pendingOps > 0) return false
    if (this.minting || this.revocations.size || this.short || this.pendingLink) return false
    if (isPairingActive(this.activePairing) || this.discovery) return false
    const active = this.active
    if (!active) return !(this.options.settings && this.remote.enabled)
    const cloudOn = this.ctx.cloud() && (this.remote.officialRelay || this.remote.communityRelay)
    const relayOn = cloudOn || this.remote.ownRelays.some((entry) => entry.enabled)
    const wantDirect = this.remote.direct.enabled ? 'listening' : 'off'
    if (!active.ready || active.generation !== this.generation || active.port < MIN_OWN_PORT) {
      return false
    }
    if (relayOn || active.listener.status.state !== wantDirect) return false
    if (active.listener.hasPendingWork !== false) return false
    const relay = active.relays.snapshot()
    const poolLive = (p: WireHostingRelay['pools'][number]) =>
      p.connected > 0 || p.nodes.length > 0 || p.state === 'connecting' || p.state === 'connected'
    if (active.relays.connected || active.relays.payload() || active.relays.canShareDesktop) {
      return false
    }
    if (relay.measuring || relay.listed || relay.pools.some(poolLive)) return false
    if (active.devices.list().length || active.server.online().length) return false
    if (active.server.sessionReports().length || active.openPorts.size) return false
    if (active.remotePairCodes.size || active.discovery.pending()) return false
    const data = active.data?.snapshot()
    return !data || (data.active.length === 0 && data.pending === undefined)
  }

  private enqueue<T>(task: () => Promise<T>): Promise<T> {
    this.pendingOps++
    const next = this.queue.then(async () => {
      try {
        return await task()
      } finally {
        this.pendingOps--
      }
    })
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
    this.pendingConfirmAttempt = null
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
    return this.remote.name ?? normalizeDeviceName((this.options.hostName ?? hostname)()) ?? 'Oinas'
  }

  private buildBody(): SnapshotBody {
    const active = this.active
    const direct = active?.listener.status
    const remote = this.remote
    const port = remote.direct.port ?? this.lastPort
    const online = new Set(active?.server.online())
    const sessions = active ? projectSessions(active.server.sessionReports()) : []
    return {
      enabled: active !== null,
      name: this.computerName,
      named: remote.name !== null,
      directEnabled: remote.direct.enabled,
      ...this.web.snapshot(),
      webPushReady: active?.notifications !== null && active?.notifications !== undefined,
      allowUserForwards: remote.allowUserForwards,
      allowLanForwards: remote.allowLanForwards,
      inboxConfirm: remote.inbox.requireConfirm,
      inboxMinFree: remote.inbox.minFreeBytes,
      inboxCustomDir: remote.inbox.dir !== null,
      ...(active?.data ? { data: active.data.snapshot() } : {}),
      ...(port !== null ? { configuredPort: port } : {}),
      preventSleep: remote.preventSleep,
      cloud: this.ctx.cloud(),
      relay: active
        ? { ...active.relays.snapshot(), webhookRelayId: remote.webhookRelayId ?? null }
        : idleRelay(remote),
      ...(active && this.discovery ? { discovery: { ...this.discovery.shown } } : {}),
      state: direct?.state ?? 'off',
      ...(direct && direct.state !== 'off' ? { port: direct.port } : {}),
      ...(direct?.state === 'failed' ? { reason: direct.reason } : {}),
      plainTextKey: this.plainTextKey || !!active?.relays.plainTextKey,
      addresses: direct?.state === 'listening' ? projectAddresses(direct.addresses) : [],
      ...(remote.direct.addresses.length
        ? { ownAddresses: projectAddresses(remote.direct.addresses) }
        : {}),
      ...(remote.direct.listen !== null ? { listen: remote.direct.listen } : {}),
      ...(direct?.state === 'listening' && direct.on ? { listenOn: [...direct.on] } : {}),
      ...(direct && direct.state !== 'off' && direct.unavailable?.length
        ? { unavailable: direct.unavailable }
        : {}),
      ...(sessions.length ? { sessions } : {}),
      devices: (() => {
        const currentAccount = this.ctx.cloud()
          ? (active?.relays.accountId ?? this.options.account?.().relayAccountId() ?? null)
          : null
        return active
          ? active.devices
              .list()
              .slice(0, MAX_DEVICES_SHOWN)
              .map((device) => projectDevice(device, online, currentAccount))
          : this.offDevices.map(({ device, account }) => ({
              ...device,
              online: false,
              ...(otherAccount({ account }, currentAccount) ? { otherAccount: true } : {}),
            }))
      })(),
      pairing: this.activePairing ? { ...this.activePairing } : null,
    }
  }

  private applyDiscovery(generation: number, event: DiscoveryRequestEvent): void {
    if (this.closed || this.active?.generation !== generation) return
    const { request, requestId: serverId } = event
    const previous = this.discovery?.serverId === serverId ? this.discovery.shown : undefined
    // An approval on another device belongs to that device. Do not reopen its prompt here
    // when the joining phone confirms the match.
    if (request.state === 'closed' || (request.approved && !previous?.approved)) {
      this.discovery = undefined
    } else {
      this.discovery = {
        serverId,
        shown: {
          requestId: previous?.requestId ?? ++this.nextRequestId,
          name: sanitizeText(request.device.name, MAX_LABEL_CHARS) ?? 'Device',
          platform: sanitizeText(request.device.platform, MAX_PLATFORM_CHARS) ?? 'unknown',
          kind: sanitizeText(request.device.kind, MAX_PLATFORM_CHARS) ?? 'unknown',
          deviceConfirmed: request.deviceConfirmed,
          expiresAt: request.expiresAt,
          approved: request.approved === true,
          code: request.code,
        },
      }
    }
    this.active?.notifications?.discoveryChanged(event)
    this.active?.admin?.discoveryChanged(event)
    this.emitIfChanged()
  }

  private answerDiscovery(requestId: number, accept: boolean): WireHostingSnapshot {
    const active = this.active
    const discovery = this.discovery
    if (
      !active ||
      !discovery ||
      discovery.shown.requestId !== requestId ||
      discovery.shown.expiresAt <= this.now()
    ) {
      throw new PreviewError('conflict')
    }
    const { serverId, shown } = discovery
    if (accept && (shown.approved || !/^\d{6}$/.test(shown.code))) {
      throw new PreviewError('conflict')
    }
    // pending() excludes answered requests, but the owner may still withdraw a yes.
    if (!active.discovery.answer(serverId, accept, normalizeDeviceName(shown.name) ?? 'Device')) {
      throw new PreviewError('conflict')
    }
    if (accept) shown.approved = true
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

  private pairingBrowsers(link: string): PendingInviteLink['browsers'] {
    const current = this.active
    const payload = parsePairingLink(link)
    if (!current || !payload) return []
    const relay = payload.relay
    const advertised = new Set([
      ...(relay?.urls ?? []),
      ...(relay?.owns?.map((item) => item.url) ?? []),
    ])
    if (relay?.own) advertised.add(relay.own.url)
    const sources = current.relays.browserSources().filter((item) => advertised.has(item.url))
    const direct =
      this.web.snapshot().webEnabled &&
      this.remote.direct.enabled &&
      current.listener.status.state === 'listening'
    return browserLinks(
      link,
      this.remote.direct.addresses,
      this.ctx.cloud(),
      sources,
      direct,
    ).flatMap(({ link: target, address, relay: own }) => {
      const url = URL.parse(target)
      if (!url || url.username || url.password || url.search) return []
      const kind: PairBrowser['kind'] = own
        ? 'relay'
        : url.origin === HOSTED_WEB_URL
          ? 'hosted'
          : 'direct'
      return [
        { link: target, kind, origin: url.origin, label: sanitizeText(address, 180) ?? url.host },
      ]
    })
  }

  private applyPairingState(generation: number, codeId: number, state: PairingState): void {
    if (this.closed || this.active?.generation !== generation) return
    const remoteListener = this.active.remotePairCodes.get(codeId)
    if (remoteListener) {
      if (state.state === 'added' || state.state === 'void') {
        this.active.remotePairCodes.delete(codeId)
      }
      remoteListener(state)
      return
    }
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
          browsers: this.pairingBrowsers(state.link),
        }
        this.pendingConfirmName = null
        this.pendingConfirmAttempt = null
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
        this.pendingConfirmAttempt = state.attempt ?? null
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
    current.ready = false
    this.unbindNativeSync(current)
    this.discovery = undefined
    current.detachNotifications?.()
    current.detachNotifications = null
    current.notifications?.stop()
    current.notifications = null
    current.admin?.closeAllPairing()
    current.admin = null
    current.remotePairCodes.clear()
    current.detachSync?.()
    current.data?.close()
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
        .map((device) => toStoredOffDevice(device))
      await stopping
    }
  }

  private async loadWebPreference(): Promise<void> {
    const settingWeb = this.options.settings ? this.remote.direct.web === true : undefined
    const { migrateToSettings } = await this.web.load(checkProfilePath, settingWeb)
    if (migrateToSettings && this.options.settings && !this.closed) {
      try {
        await this.saveEdit({ field: 'directWeb', value: true })
      } catch {
        // Keep legacy gpui-web.json opt-in active even if settings persistence is temporarily unavailable.
      }
    }
  }

  private async applyDirectWeb(enabled: boolean): Promise<void> {
    if (enabled && (!this.options.webRoot || !this.remote.direct.enabled)) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.active) await this.loadWebPreference()
    const previous = this.web.snapshot().webEnabled
    await prepareHostingFolder(this.ctx.profile)
    if (this.options.webRoot) {
      await this.web.set(enabled, checkProfilePath)
    }
    if (this.options.settings) {
      try {
        await this.saveEdit({ field: 'directWeb', value: enabled })
      } catch (error) {
        if (this.options.webRoot) await this.web.set(previous, checkProfilePath).catch(() => {})
        throw error
      }
    }
    if (this.active) {
      await this.active.listener.apply({ ...this.remote.direct, port: this.active.port })
      this.active.pairing.stop()
      this.active.admin?.settingsChanged(this.options.settings?.snapshot() ?? DEFAULT_SETTINGS)
    }
  }

  private async handleStatus(): Promise<WireHostingSnapshot> {
    if (!this.active) {
      const profile = validateProfileRoot(this.ctx.profile)
      await checkHostingPaths(profile)
      this.plainTextKey = await peekPlainTextKey(profile)
      await this.loadWebPreference()
      this.offDevices = await peekStoredDevices(profile, this.logWriter)
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async resolvePort(
    profile: string,
    requested?: number,
    preferred?: number,
  ): Promise<number> {
    if (requested !== undefined) return requested
    if (this.remote.direct.port !== null) return this.remote.direct.port
    if (this.lastPort !== null) return this.lastPort
    const configured = await readConfiguredDirectPort(profile)
    if (configured !== null) return configured
    if (preferred !== undefined && isPort(preferred) && preferred >= MIN_OWN_PORT) return preferred
    const picked = (this.options.pickPort ?? randomDirectPort)()
    if (!isPort(picked) || picked < MIN_OWN_PORT) {
      throw new PreviewError('host_start_failed')
    }
    return picked
  }

  // Serialize reviewed network edits with local relay changes. A metadata-only
  // sync must never reassign a stored access key, start a listener or pair a peer.
  // Never return host/device identities, only the per-relay access key map.
  syncRelaySecrets(
    assertAlive: () => void,
    change?: { id: string; key: string | null; endpoint?: { url: string; pin: string | null } },
  ): Promise<Record<string, string>> {
    return this.enqueue(async () => {
      assertAlive()
      if (this.closed || !this.options.settings) throw new PreviewError('operation_restricted')
      const profile = validateProfileRoot(this.ctx.profile)
      const cipher = this.options.cipher ?? liveIdentityCipher
      if (!(await cipher.available()) || cipher.plainText())
        throw new PreviewError('operation_restricted')
      if (change?.key) await prepareHostingFolder(profile)
      await checkRelayFiles(profile)
      const keys = await loadAccessKeys(profile, cipher, { encryptedOnly: true })
      assertAlive()
      if (this.closed) throw new PreviewError('session_closed')
      if (!change) return keys
      if (change.key === null) delete keys[change.id]
      else {
        const relay = this.remote.ownRelays.find((r) => r.id === change.id)
        if (
          !change.endpoint ||
          !relay ||
          relay.url !== change.endpoint.url ||
          relay.pin !== change.endpoint.pin
        )
          throw new PreviewError('conflict')
        keys[change.id] = change.key
      }
      await saveAccessKeys(profile, cipher, keys, { encryptedOnly: true })
      if (!this.closed && this.active) {
        this.active.pairing.stop()
        await this.active.relays.apply(this.remote, true)
        this.commitSnapshot(this.buildBody(), true)
      }
      assertAlive()
      return keys
    })
  }

  syncNetwork(
    touchesOwnRelay: boolean,
    transform: (current: SettingsFile, hasLocalKey: (id: string) => boolean) => SettingsFile,
    assertAlive: () => void,
  ): Promise<void> {
    return this.enqueue(async () => {
      assertAlive()
      const { settings, cipher } = this.options
      if (this.closed || !settings) throw new PreviewError('operation_restricted')
      const keyed = new Set<string>()
      if (touchesOwnRelay) {
        const profile = validateProfileRoot(this.ctx.profile)
        await checkRelayFiles(profile)
        assertAlive()
        const keys = await loadAccessKeys(profile, cipher ?? liveIdentityCipher)
        for (const id of Object.keys(keys)) keyed.add(id)
      }
      const previous = this.remote
      await settings.mutate((current) => {
        assertAlive()
        if (this.closed) throw new PreviewError('session_closed')
        return transform(current, (id) => keyed.has(id))
      })
      const current = this.active
      if (!this.closed && current) {
        if (
          previous.allowUserForwards !== this.remote.allowUserForwards ||
          previous.allowLanForwards !== this.remote.allowLanForwards ||
          previous.inbox.requireConfirm !== this.remote.inbox.requireConfirm
        ) {
          current.data?.changed('inboxConfirm')
        }
        if (
          !isDeepStrictEqual(previous.ownRelays, this.remote.ownRelays) ||
          previous.communityRelay !== this.remote.communityRelay ||
          previous.officialRelay !== this.remote.officialRelay ||
          previous.relayMode !== this.remote.relayMode ||
          !isDeepStrictEqual(previous.relayRegions, this.remote.relayRegions) ||
          !isDeepStrictEqual(previous.relayOrder, this.remote.relayOrder)
        ) {
          current.pairing.stop()
          await current.relays.apply(this.remote)
        }
      }
      assertAlive()
      if (this.closed) throw new PreviewError('session_closed')
      this.commitSnapshot(this.buildBody(), true)
    })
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
    if (edit.field === 'directWeb') {
      await checkHostingPaths(this.ctx.profile)
      await this.applyDirectWeb(edit.value)
      return this.commitSnapshot(this.buildBody(), true)!
    }
    const current = this.active
    if (edit.field === 'addRelay' || edit.field === 'updateRelay')
      await prepareHostingFolder(this.ctx.profile)
    await this.saveEdit(edit)
    try {
      if (this.closed) throw new PreviewError('session_closed')
      if (edit.field === 'port') this.lastPort = edit.value
      if (current) {
        if (edit.field === 'port' && current.port !== edit.value) {
          return this.handleStart(edit.value)
        }
        if (edit.field === 'name') current.server.setHostName(this.computerName)
        const addressesChanged = edit.field === 'addAddress' || edit.field === 'removeAddress'
        if (
          addressesChanged ||
          [
            'pool',
            'direct',
            'listen',
            'move',
            'relayMode',
            'addRelay',
            'updateRelay',
            'removeRelay',
          ].includes(edit.field)
        ) {
          current.pairing.stop()
        }
        if (edit.field === 'direct' || addressesChanged || edit.field === 'listen') {
          if (!this.remote.direct.enabled) this.unbindNativeSync(current)
          await current.listener.apply({ ...this.remote.direct, port: current.port })
          this.syncNativeAttachment(current)
        }
        if (
          [
            'allowUserForwards',
            'allowLanForwards',
            'inboxDir',
            'inboxConfirm',
            'inboxMinFree',
          ].includes(edit.field)
        ) {
          current.data?.changed(edit.field)
        } else if (
          !addressesChanged &&
          edit.field !== 'listen' &&
          edit.field !== 'preventSleep' &&
          edit.field !== 'direct' &&
          edit.field !== 'port' &&
          edit.field !== 'webhookRelayId'
        ) {
          await current.relays.apply(this.remote)
        }
        if (
          [
            'pool',
            'move',
            'relayMode',
            'addRelay',
            'updateRelay',
            'removeRelay',
            'webhookRelayId',
          ].includes(edit.field)
        ) {
          this.options.onOwnRelaysChanged?.()
        }
        current.admin?.settingsChanged(this.options.settings?.snapshot() ?? DEFAULT_SETTINGS)
        current.admin?.remoteChanged(this.buildRemoteStatus(current))
      } else if (
        ['pool', 'addRelay', 'updateRelay', 'removeRelay', 'webhookRelayId'].includes(edit.field)
      ) {
        this.options.onOwnRelaysChanged?.()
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

  private buildRemoteStatus(current: ActiveHosting): RemoteStatus {
    const relay = current.relays.relayReport()
    return {
      state: 'on',
      hostName: current.server.options.host.name,
      systemName: current.server.options.host.systemName ?? current.server.options.host.name,
      plainTextKey: this.plainTextKey || current.relays.plainTextKey,
      account: current.relays.accountId,
      devices: current.devices.list(),
      online: current.server.online(),
      sessions: current.server.sessionReports(),
      direct: current.listener.status,
      relay,
      ownRelayKeyEnd: relay.own?.keyEnd ?? null,
    }
  }

  private createAdminBridge(
    current: ActiveHosting,
    profile: string,
    cipher: IdentityCipher,
    runtime: HostingRuntime,
  ): HostingAdminBridge {
    const check = this.options.checkOwnRelay ?? checkRelayHere
    const settingsStore = this.options.settings
    const probe = async (opts: Parameters<typeof checkRelayHere>[0]) => {
      const checked = await check(opts)
      if (checked.ok && checked.features) {
        this.options.onOwnRelayFeatures?.(checked.url, checked.pin, checked.features)
      }
      return checked
    }
    const notifyRelays = async (): Promise<void> => {
      this.options.onOwnRelaysChanged?.()
      if (!this.closed && this.active === current) {
        current.pairing.stop()
        await current.relays.apply(this.remote)
        current.admin?.settingsChanged(settingsStore?.snapshot() ?? DEFAULT_SETTINGS)
        current.admin?.remoteChanged(this.buildRemoteStatus(current))
        this.emitIfChanged()
      }
    }
    const loadKeys = async (): Promise<Record<string, string>> => {
      await checkRelayFiles(profile)
      return loadAccessKeys(profile, cipher, { encryptedOnly: true })
    }
    const saveKeyFor = async (id: string, key: string): Promise<void> => {
      if (!(await cipher.available()) || cipher.plainText()) {
        throw new PreviewError('operation_restricted')
      }
      await prepareHostingFolder(profile)
      const before = await loadKeys()
      await saveAccessKeys(profile, cipher, { ...before, [id]: key }, { encryptedOnly: true })
    }
    const deleteKeyFor = async (id: string): Promise<void> => {
      await checkRelayFiles(profile)
      await deleteAccessKeyFor(profile, cipher, id)
    }
    const ownRelayDeps = () => {
      let cachedKeys: Record<string, string> = {}
      return {
        keys: () => cachedKeys,
        loadKeys: async () => {
          cachedKeys = await loadKeys()
          return cachedKeys
        },
        keyOf: (id: string) => cachedKeys[id] ?? null,
        saveKeyFor: async (id: string, key: string) => {
          await saveKeyFor(id, key)
          cachedKeys[id] = key
        },
        deleteKeyFor: async (id: string) => {
          await deleteKeyFor(id)
          delete cachedKeys[id]
        },
        list: () => this.remote.ownRelays,
        add: (entry: Parameters<typeof withAddedOwnRelay>[1]) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          return withAddedOwnRelay(settingsStore.snapshot(), entry).added
        },
        update: (patch: Parameters<typeof withUpdatedOwnRelay>[1]) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          return withUpdatedOwnRelay(settingsStore.snapshot(), patch).updated
        },
        remove: (id: string) => {
          if (!settingsStore) return null
          return settingsStore.snapshot().remote.ownRelays.find((entry) => entry.id === id) ?? null
        },
        flush: async () => {},
        changed: () => {
          void notifyRelays()
        },
        check: probe,
      }
    }
    return new runtime.HostingAdminBridge({
      dataPath: profile,
      settings: () => settingsStore?.snapshot() ?? DEFAULT_SETTINGS,
      updateSettings: async (patch) => {
        if (!settingsStore) throw new PreviewError('operation_restricted')
        let saved = settingsStore.snapshot()
        await settingsStore.mutate((latest) => {
          saved = mergeSettings(latest, patch)
          return saved
        })
        if (!this.closed && this.active === current) {
          if (patch.remote?.name !== undefined) {
            current.server.setHostName(this.computerName)
          }
          if (
            patch.remote?.discoverable !== undefined ||
            patch.remote?.relay !== undefined ||
            patch.remote?.officialRelay !== undefined ||
            patch.remote?.communityRelay !== undefined ||
            patch.remote?.ownRelayEnabled !== undefined ||
            patch.remote?.relayRegions !== undefined ||
            patch.remote?.relayOrder !== undefined ||
            patch.remote?.relayMode !== undefined
          ) {
            await current.relays.apply(this.remote)
          }
          if (
            patch.remote?.allowUserForwards !== undefined ||
            patch.remote?.allowLanForwards !== undefined ||
            patch.remote?.inbox !== undefined
          ) {
            current.data?.changed('inboxConfirm')
          }
          current.admin?.remoteChanged(this.buildRemoteStatus(current))
          this.emitIfChanged()
        }
        return saved
      },
      remote: {
        status: () => this.buildRemoteStatus(current),
        device: (id) => current.devices.get(id) ?? undefined,
        pair: (onChange) => {
          const codeId = ++this.nextCodeId
          current.remotePairCodes.set(codeId, onChange)
          current.pairing.open(codeId)
          return codeId
        },
        closePairing: (codeId) => {
          current.remotePairCodes.delete(codeId)
          current.pairing.close(codeId)
        },
        answerPairing: (codeId, add, name, attempt) => {
          if (!attempt || !current.pairing.answer(codeId, { add, name, attempt })) {
            throw new PreviewError('conflict')
          }
        },
        pendingDiscovery: () => current.discovery.pending(),
        answerDiscovery: async (requestId, add, name, by) => {
          const ok = current.discovery.answer(requestId, add, name, by)
          if (ok && add && current === this.active && this.discovery?.serverId === requestId) {
            this.discovery = undefined
            this.emitIfChanged()
          }
          return ok
        },
        renameDevice: async (id, name) => {
          const renamed = await current.server.renameDevice(id, name, 'device')
          if (renamed) this.emitIfChanged()
          return renamed !== null
        },
        removeDevice: async (id) => {
          const ok = await current.server.removeDevice(id, 'owner')
          if (ok) {
            current.data?.revoke(id)
            this.emitIfChanged()
          }
          return ok
        },
        activity: (id) => current.activity.list(id),
        retryDirect: async () => {
          await current.listener.apply({ ...this.remote.direct, port: current.port })
        },
        retryRelay: async () => {
          await current.relays.apply(this.remote, true)
        },
        measureRelays: () => {
          current.relays.measure()
        },
        useOwnRelay: async (input) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          const keys = await loadKeys().catch(() => ({}) as Record<string, string>)
          const existingByUrl = (url: string) =>
            settingsStore.snapshot().remote.ownRelays.find((entry) => entry.url === url)
          const currentKey = (): string | null => {
            const list = settingsStore.snapshot().remote.ownRelays
            const normalizedUrl = input.url.trim().replace(/\/+$/, '')
            const matched = list.find((entry) => entry.url === normalizedUrl)
            const id =
              matched?.id ?? list.find((entry) => entry.enabled)?.id ?? list[0]?.id ?? 'default'
            return keys[id] ?? keys.default ?? null
          }
          let appliedOwn: { url: string; pin: string | null } | null = null
          let savedKey: string | null = null
          const result = await runtime.useOwnRelay(input, {
            key: currentKey,
            saveKey: async (key) => {
              savedKey = key
            },
            current: () => settingsStore.snapshot().remote.ownRelay,
            apply: (own) => {
              appliedOwn = own
            },
            changed: () => {},
            check: probe,
          })
          if (result.ok && appliedOwn) {
            const own = appliedOwn as { url: string; pin: string | null }
            const existing = existingByUrl(own.url)
            const targetId =
              existing?.id ??
              withAddedOwnRelay(settingsStore.snapshot(), {
                url: own.url,
                pin: own.pin,
                name: null,
                enabled: true,
              }).added.id
            const effectiveKey = savedKey ?? currentKey()
            const previousKey = keys[targetId] ?? null
            const wroteKey = effectiveKey !== null && effectiveKey !== previousKey
            if (wroteKey) {
              await saveKeyFor(targetId, effectiveKey)
            }
            try {
              await settingsStore.mutate((latest) => {
                const match = latest.remote.ownRelays.find((entry) => entry.url === own.url)
                if (match) {
                  return withUpdatedOwnRelay(latest, {
                    id: match.id,
                    url: own.url,
                    pin: own.pin,
                    enabled: true,
                  }).settings
                }
                return withAddedOwnRelay(latest, {
                  id: targetId,
                  url: own.url,
                  pin: own.pin,
                  name: null,
                  enabled: true,
                }).settings
              })
            } catch (error) {
              if (wroteKey) {
                if (previousKey !== null) await saveKeyFor(targetId, previousKey).catch(() => {})
                else await deleteKeyFor(targetId).catch(() => {})
              }
              throw error
            }
            await notifyRelays()
          }
          return result
        },
        addOwnRelay: async (input) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          const deps = ownRelayDeps()
          await deps.loadKeys().catch(() => {})
          let addedEntry: (Parameters<typeof withAddedOwnRelay>[1] & { id: string }) | null = null
          const result = await runtime.addOwnRelay(input, {
            ...deps,
            add: (entry) => {
              const { added } = withAddedOwnRelay(settingsStore.snapshot(), entry)
              addedEntry = { ...entry, id: added.id }
              return added
            },
            changed: () => {},
          })
          if (result.ok && addedEntry) {
            const entryToPersist = addedEntry as Parameters<typeof withAddedOwnRelay>[1] & {
              id: string
            }
            try {
              await settingsStore.mutate(
                (latest) => withAddedOwnRelay(latest, entryToPersist).settings,
              )
            } catch (error) {
              await deleteKeyFor(entryToPersist.id).catch(() => {})
              throw error
            }
            await notifyRelays()
          }
          return result
        },
        updateOwnRelay: async (input) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          const deps = ownRelayDeps()
          await deps.loadKeys().catch(() => {})
          const previousKey = deps.keyOf(input.id)
          let keyMutated = false
          let updatedPatch: Parameters<typeof withUpdatedOwnRelay>[1] | null = null
          const result = await runtime.updateOwnRelay(input, {
            ...deps,
            saveKeyFor: async (id, key) => {
              await deps.saveKeyFor(id, key)
              keyMutated = true
            },
            update: (patch) => {
              updatedPatch = patch
              return withUpdatedOwnRelay(settingsStore.snapshot(), patch).updated
            },
            changed: () => {},
          })
          if (result.ok && updatedPatch) {
            const patchToPersist = updatedPatch
            try {
              await settingsStore.mutate(
                (latest) => withUpdatedOwnRelay(latest, patchToPersist).settings,
              )
            } catch (error) {
              if (keyMutated) {
                if (previousKey !== null) await saveKeyFor(input.id, previousKey).catch(() => {})
                else await deleteKeyFor(input.id).catch(() => {})
              }
              throw error
            }
            await notifyRelays()
          }
          return result
        },
        removeOwnRelay: async (id) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          const deps = ownRelayDeps()
          await deps.loadKeys().catch(() => {})
          const previousKey = deps.keyOf(id)
          const removed = await runtime.removeOwnRelay(id, {
            ...deps,
            changed: () => {},
          })
          if (removed) {
            try {
              await settingsStore.mutate((latest) => withoutOwnRelay(latest, id).settings)
            } catch (error) {
              if (previousKey !== null) await saveKeyFor(id, previousKey).catch(() => {})
              throw error
            }
            await notifyRelays()
          }
        },
        reorderRelays: async (order) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          await settingsStore.mutate((latest) => withRelayOrder(latest, order))
          await notifyRelays()
        },
        setRelayMode: async (mode) => {
          if (!settingsStore) throw new PreviewError('operation_restricted')
          await settingsStore.mutate((latest) => withRelayMode(latest, mode))
          await notifyRelays()
        },
      },
      info: () => ({
        name: 'Oinas',
        version: current.server.options.host.version,
        system:
          current.server.options.host.systemName ||
          `${current.server.options.host.platform} ${process.arch}`,
        userDataPath: profile,
        isPackaged: true,
        sharing: false,
        updates: false,
        thumbnails: false,
        remoteSwitch: true,
        remotePair: this.options.remotePair === true,
        webRemoteAdmin: this.options.allowWebRemoteAdmin === true && this.remote.webRemoteAdmin,
        remoteReset: true,
        ownRelay: true,
        dualRelay: true,
        multiRelay: true,
        relayMeasure: true,
        storage: Boolean(this.options.storage),
      }),
      remoteAlwaysOn: false,
      remotePair: this.options.remotePair === true,
      allowWebRemoteAdmin: this.options.allowWebRemoteAdmin === true,
      storage: this.options.storage ?? null,
      send: (event, deviceId, except) => {
        if (!this.closed && this.active === current) {
          current.server.adminEvent(event, deviceId, except)
        }
      },
    })
  }

  private async handleStart(
    requestedPort?: number,
    preferredPort?: number,
  ): Promise<WireHostingSnapshot> {
    const profile = validateProfileRoot(this.ctx.profile)
    const port = await this.resolvePort(profile, requestedPort, preferredPort)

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

    let runtime: HostingRuntime
    try {
      runtime = await import('./live-hosting-runtime')
    } catch (error) {
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }
    if (aborted()) throw new PreviewError('operation_restricted')

    runtime.installNodeRemoteRuntime()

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
    let hostId: string
    let devices: DeviceStore
    let activity: ActivityLog
    let systemName: string
    const uploads = join(profile, ...UPLOADS_DIR)
    try {
      staticKey = await importKeyPair(Buffer.from(identity.privateKey, 'base64'))
      hostId = createHash('sha256').update(staticKey.publicKey).digest('hex').slice(0, 32)
      const [loadedDevices, loadedActivity, resolvedSystemName] = await Promise.all([
        runtime.DeviceStore.load(profile, this.storageLog, this.now),
        runtime.ActivityLog.load(profile, this.storageLog, this.now),
        (this.options.systemName ?? defaultSystemName)().catch(() => ''),
        runtime.clearUploads(uploads),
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
    const discovery = new runtime.DiscoveryRequests({
      send: (event) => this.applyDiscovery(generation, event),
      now: this.now,
    })
    let serverRef: RemoteServer | null = null
    const pairing = new runtime.PairingCodes({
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
      current.admin?.remoteChanged(this.buildRemoteStatus(current))
      this.emitIfChanged()
    }

    // Sharing still requires its own explicit approval. The remote desktop service
    // checks each lane's actual transport and refuses main and community relays.
    const hostPlatform: Platform = this.options.platform ?? process.platform
    let activeRef: ActiveHosting | null = null
    const server = new runtime.RemoteServer({
      staticKey,
      devices,
      activity,
      pairing,
      discovery,
      account: () => relays.accountId,
      clientId: () => relays.clientId,
      relay: () => relays.payload(),
      relayId: () => relays.relayId,
      notifications: () => activeRef?.notifications ?? null,
      admin: (deviceId, method, params) =>
        activeRef?.admin
          ? activeRef.admin.answer(deviceId, method, params)
          : Promise.resolve({
              error: { code: 'unavailable', message: 'Host admin is unavailable' },
            }),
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
      joined: (device, via) => {
        // RemoteServer publishes the current device snapshot first. Tie the
        // one-shot notice to that revision, never to an inferred list delta.
        if (this.closed || this.active?.generation !== generation) return
        activeRef?.notifications?.deviceJoined(device)
        activeRef?.admin?.deviceJoined(
          { id: device.id, name: device.name, platform: device.platform },
          via,
        )
        if (!this.shownDeviceIds.has(device.id)) return
        this.ctx.emit(0, { event: 'deviceJoined', revision: this.revision, deviceId: device.id })
      },
      log: this.serverLog,
      now: this.now,
      ...(this.options.resumeMs !== undefined ? { resumeMs: this.options.resumeMs } : {}),
    })
    serverRef = server
    const relays: HostingRelays = new runtime.HostingRelays(server, {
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
    await this.loadWebPreference()
    if (aborted()) {
      pairing.stop()
      await Promise.all([server.stop('stopping').catch(() => {}), relays.stop().catch(() => {})])
      throw new PreviewError('operation_restricted')
    }
    if (this.options.webRoot) {
      listenerOptions.web = this.web.listener(listenerOptions, runtime.WebServer)
    }
    const listener = this.options.createListener
      ? this.options.createListener(listenerOptions)
      : new runtime.DirectListener(listenerOptions)

    let notifications: DeviceNotifications | null = null
    try {
      const signing = await relays.ensureSigningKey()
      if (aborted()) throw new PreviewError('operation_restricted')
      if (signing) {
        const [{ DeviceNotifications }, { webPushStoreKey }] = await Promise.all([
          import('../../../src/remote-host/notifications'),
          import('../../../src/remote-host/web-push'),
        ])
        if (aborted()) throw new PreviewError('operation_restricted')
        notifications = new DeviceNotifications({
          devices,
          key: signing.key,
          hostId: signing.id,
          url: this.options.pushUrl ?? PUSH_URL,
          hostName: () => server.options.host.name,
          token: () => relays.relayToken,
          showing: (deviceId, sessionId) => server.showing(deviceId, sessionId),
          foreground: (deviceId) => server.foreground(deviceId),
          focusedSessions: (deviceId) => server.focusedSessions(deviceId),
          tell: (deviceId, message) => server.withdrawn(deviceId, message),
          storeKey: webPushStoreKey(Buffer.from(identity.privateKey, 'base64')),
          log: this.serverLog,
          ...(this.options.pushFetch ? { fetch: this.options.pushFetch } : {}),
          ...(this.options.pushMergeMs !== undefined ? { mergeMs: this.options.pushMergeMs } : {}),
        })
      }
    } catch (error) {
      pairing.stop()
      listener.stop()
      await Promise.all([server.stop('stopping').catch(() => {}), relays.stop().catch(() => {})])
      throw error instanceof PreviewError ? error : new PreviewError('host_start_failed')
    }

    const active: ActiveHosting = {
      generation,
      hostId,
      data: null,
      notifications,
      detachNotifications: notifications
        ? (this.options.notificationFeed?.attach(notifications) ?? null)
        : null,
      admin: null,
      remotePairCodes: new Map(),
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
      ready: false,
    }
    activeRef = active
    active.admin = this.createAdminBridge(active, profile, cipher, runtime)

    this.plainTextKey = identity.plainText
    this.lastPort = port
    this.active = active
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null

    this.suppressEmit = true
    try {
      if (this.options.settings) {
        active.data = new runtime.HostingData({
          probeListeningPorts: this.options.probeListeningPorts,
          settings: () => this.remote,
          active: () => !this.closed && this.active === active,
          known: (id) => !!devices.get(id),
          blocked: (candidate) => candidate === active.port || candidate === active.boundPort,
          nextId: () => ++this.nextRequestId,
          changed: () => this.emitIfChanged(),
          label: sanitizeText,
        })
        active.data.bind(server.dataLaneRouter)
        active.detachSync = this.options.syncRelay?.attach(
          server.dataLaneRouter,
          (deviceId) => !this.closed && this.active === active && !!devices.get(deviceId),
        )
      }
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

    active.ready = true
    this.syncNativeAttachment(active)
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleStop(): Promise<WireHostingSnapshot> {
    this.generation++
    this.clearSecrets()
    this.activePairing = null
    this.lastAddedDeviceId = null
    if (this.active) {
      this.active.ready = false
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
      const attempt = this.pendingConfirmAttempt
      const pending = this.activePairing
      if (!attempt || !active.pairing.answer(codeId, { add: accept, name, attempt })) {
        throw new PreviewError('conflict')
      }
      if (accept) pending.approved = true
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleCopy(
    codeId: number,
    browserIndex?: number,
    linkRevision?: number,
  ): Promise<WireHostingCopyResult> {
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
    // The caller can select a previously shown address only. Never accept a
    // caller-supplied URL or move a secret to a new address after a route change.
    const browser = browserIndex === undefined ? undefined : pending.browsers[browserIndex]
    if (browserIndex !== undefined) {
      if (pending.linkRevision !== linkRevision) throw new PreviewError('conflict')
      if (!browser) throw new PreviewError('invalid_request')
      if (!this.pairingBrowsers(pending.link).some((item) => item.link === browser.link))
        throw new PreviewError('conflict')
      this.clearShortCode()
    }
    return {
      codeId: pending.codeId,
      linkRevision: pending.linkRevision,
      link: browser?.link ?? pending.link,
      ...(browser ? { browserIndex } : {}),
      ...(pending.browsers.length
        ? { browsers: pending.browsers.map(({ kind, origin, label }) => ({ kind, origin, label })) }
        : {}),
      expiresAt: pending.expiresAt,
    }
  }

  private async changeDevice(
    deviceId: string,
    revision: number,
    renameTo?: string,
  ): Promise<WireHostingSnapshot> {
    if (this.revision === 0 || revision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (!this.shownDeviceIds.has(deviceId)) {
      throw new PreviewError('not_found')
    }
    const profile = validateProfileRoot(this.ctx.profile)
    await checkHostingPaths(profile)
    await assertSupportedDevicesVersion(profile, this.logWriter)
    if (this.closed || revision !== this.revision) throw new PreviewError('conflict')
    if (renameTo !== undefined) {
      const current = this.active
      let devices: DeviceStore
      let activity: ActivityLog
      if (current) {
        devices = current.devices
        activity = current.activity
      } else {
        const [{ DeviceStore }, { ActivityLog }] = await Promise.all([
          import('../../../src/remote-host/devices'),
          import('../../../src/remote-host/activity'),
        ])
        if (this.closed || revision !== this.revision || this.active) {
          throw new PreviewError('conflict')
        }
        const [loadedDevices, loadedActivity] = await Promise.all([
          DeviceStore.load(profile, this.storageLog, this.now),
          ActivityLog.load(profile, this.storageLog, this.now),
        ])
        devices = loadedDevices
        activity = loadedActivity
      }
      const before = devices.get(deviceId)
      if (!before || this.closed || revision !== this.revision) throw new PreviewError('conflict')
      this.suppressEmit = true
      try {
        const renamed = current
          ? await current.server.renameDevice(deviceId, renameTo, 'owner')
          : await devices.rename(deviceId, renameTo)
        if (!renamed) throw new PreviewError('conflict')
        if (!current && before.name !== renameTo)
          activity.record(deviceId, {
            kind: 'renamed',
            from: before.name,
            to: renameTo,
            by: 'owner',
          })
        await devices.flush()
        const saved = await readJsonFile(join(profile, ...DEVICES_FILE))
        if (
          saved.kind !== 'ok' ||
          !isRecord(saved.value) ||
          !Array.isArray(saved.value.devices) ||
          !saved.value.devices.some(
            (entry) => isRecord(entry) && entry.id === deviceId && entry.name === renameTo,
          )
        ) {
          this.logWriter('error', 'hosting', 'hosting_storage_write_failed')
          throw new PreviewError('request_failed')
        }
        if (!current) {
          await activity.flush()
          this.offDevices = devices
            .list()
            .slice(0, MAX_DEVICES_SHOWN)
            .map((device) => toStoredOffDevice(device))
        }
        return this.commitSnapshot(this.buildBody(), true)!
      } finally {
        this.suppressEmit = false
      }
    }
    if (this.active) {
      const current = this.active
      if (!current.devices.get(deviceId)) {
        throw new PreviewError('conflict')
      }
      this.suppressEmit = true
      let removed: boolean
      try {
        removed = await current.server.removeDevice(deviceId, 'owner')
        if (removed) current.data?.revoke(deviceId)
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

    const [{ DeviceStore }, { ActivityLog }] = await Promise.all([
      import('../../../src/remote-host/devices'),
      import('../../../src/remote-host/activity'),
    ])
    if (this.closed || revision !== this.revision || this.active) {
      throw new PreviewError('conflict')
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
      .map((device) => toStoredOffDevice(device))
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async handleDisconnectDevice(
    deviceId: string,
    revision: number,
  ): Promise<WireHostingSnapshot> {
    const active = this.active
    if (!active) throw new PreviewError('session_not_started')
    if (this.revision === 0 || revision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (!this.shownDeviceIds.has(deviceId) || !active.devices.get(deviceId)) {
      throw new PreviewError('not_found')
    }
    this.suppressEmit = true
    try {
      active.data?.revoke(deviceId)
      await active.server.disconnectDevice(deviceId)
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private handleListenChoices(): { choices: ListenChoice[] } {
    const raw = listenChoices((this.options.interfaces ?? networkInterfaces)())
    return {
      choices: raw.flatMap((choice) => {
        const name = sanitizeText(choice.name, 256)
        if (!name || choice.addresses.length === 0) return []
        return [{ name, addresses: choice.addresses.slice(0, MAX_ADDRESSES_SHOWN) }]
      }),
    }
  }

  private async deviceActivity(deviceId: string) {
    if (!this.shownDeviceIds.has(deviceId)) throw new PreviewError('not_found')
    const profile = validateProfileRoot(this.ctx.profile)
    await checkHostingPaths(profile)
    let log = this.active?.activity
    if (!log) {
      const { ActivityLog } = await import('../../../src/remote-host/activity')
      if (this.closed || !this.shownDeviceIds.has(deviceId)) throw new PreviewError('conflict')
      log = await ActivityLog.load(profile, this.storageLog, this.now)
    }
    if (this.closed || !this.shownDeviceIds.has(deviceId)) throw new PreviewError('conflict')
    return {
      deviceId,
      events: log.list(deviceId).map((event) => ({
        at: event.at,
        kind: event.kind,
        ...('via' in event && event.via ? { via: event.via } : {}),
        ...('by' in event ? { by: event.by } : {}),
        ...(event.kind === 'renamed'
          ? { from: sanitizeText(event.from, 64), to: sanitizeText(event.to, 64) }
          : {}),
        ...('title' in event
          ? { title: event.title ? sanitizeText(redactLogText(event.title), 160) : null }
          : {}),
        ...('projectPath' in event
          ? { project: sanitizeText(basename(event.projectPath), 128) }
          : {}),
      })),
    }
  }

  private async resetHosting(revision: number) {
    const current = this.active
    if (!current) throw new PreviewError('session_not_started')
    const profile = validateProfileRoot(this.ctx.profile)
    await checkHostingPaths(profile)
    await checkRelayFiles(profile)
    await assertSupportedDevicesVersion(profile, this.logWriter)
    if (this.closed || this.revision !== revision || current !== this.active)
      throw new PreviewError('conflict')
    this.suppressEmit = true
    try {
      try {
        await current.server.reset()
      } finally {
        await this.teardownActive(current, 'stopping')
      }
      const saved = await readJsonFile(join(profile, ...DEVICES_FILE))
      if (
        saved.kind !== 'ok' ||
        !isRecord(saved.value) ||
        !Array.isArray(saved.value.devices) ||
        saved.value.devices.length ||
        !Array.isArray(saved.value.removed) ||
        saved.value.removed.length
      ) {
        this.logWriter('error', 'hosting', 'hosting_storage_write_failed')
        throw new PreviewError('request_failed')
      }
      // Only the two incoming identities change. Never touch the outgoing
      // device key or the list of computers to which this client connects.
      const cipher = this.options.cipher ?? liveIdentityCipher
      await checkHostingPaths(profile)
      await checkRelayFiles(profile)
      await newIdentity(profile, cipher)
      await newRelayKey(profile, cipher)
      if (this.closed) throw new PreviewError('session_closed')
      return await this.handleStart(current.port)
    } catch (error) {
      this.suppressEmit = false
      this.emitIfChanged()
      throw error
    } finally {
      this.suppressEmit = false
    }
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseRequest(data)
    // Generating a short code is optional and may be cancelled while the request is in flight.
    if (request.action === 'shortCode') return this.issueShortCode(request.codeId)
    // Window presence updates must never queue behind slow relay probes or host startup.
    if (request.action === 'presence') {
      if (this.options.notificationFeed) {
        this.options.notificationFeed.setPresent(request.present)
      } else {
        this.active?.notifications?.setPresent(request.present)
      }
      return { ok: true, present: request.present }
    }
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
            if (request.revision !== undefined && request.revision !== this.revision)
              throw new PreviewError('conflict')
            return await this.handleConfigure(request.edit)
          case 'refreshPorts': {
            if (!this.active?.data) throw new PreviewError('session_not_started')
            await this.active.data.refreshPorts()
            return this.commitSnapshot(this.buildBody(), true)!
          }
          case 'answerInbox':
          case 'disconnectForwards': {
            const data = this.active?.data
            if (!data) throw new PreviewError('session_not_started')
            if (request.action === 'answerInbox') data.answer(request.requestId, request.accept)
            else {
              if (request.revision !== this.revision) throw new PreviewError('conflict')
              data.disconnectAll()
            }
            return this.commitSnapshot(this.buildBody(), true)!
          }
          case 'discovery':
            return this.answerDiscovery(request.requestId, request.accept)
          case 'listenChoices':
            return this.handleListenChoices()
          case 'disconnectDevice':
            return await this.handleDisconnectDevice(request.deviceId, request.revision)
          case 'retryRelay':
          case 'measure':
            if (!this.active) throw new PreviewError('session_not_started')
            if (request.action === 'retryRelay') await this.active.relays.apply(this.remote, true)
            else {
              const hasSessions = this.active.server.sessionReports().length > 0
              this.active.server.probeSessions()
              try {
                this.active.relays.measure()
              } catch (error) {
                if (
                  !hasSessions ||
                  !(error instanceof PreviewError) ||
                  error.code !== 'operation_restricted'
                ) {
                  throw error
                }
              }
            }
            return this.commitSnapshot(this.buildBody(), true)!
          case 'start': {
            const started = await this.handleStart(request.port)
            await this.persistEnabled(true)
            return started
          }
          case 'stop': {
            const stopped = await this.handleStop()
            await this.persistEnabled(false)
            return stopped
          }
          case 'invite':
            return await this.handleInvite()
          case 'cancel':
            return await this.handleCancel(request.codeId)
          case 'answer':
            return await this.handleAnswer(request.codeId, request.requestId, request.accept)
          case 'revoke':
            return await this.changeDevice(request.deviceId, request.revision)
          case 'renameDevice':
            return await this.changeDevice(request.deviceId, request.revision, request.name)
          case 'deviceActivity':
            return await this.deviceActivity(request.deviceId)
          case 'reset':
            return await this.resetHosting(request.revision)
          case 'directWeb': {
            if (request.enabled && (!this.options.webRoot || !this.remote.direct.enabled))
              throw new PreviewError('operation_restricted')
            await checkHostingPaths(this.ctx.profile)
            if (this.closed || request.revision !== this.revision)
              throw new PreviewError('conflict')
            await this.applyDirectWeb(request.enabled)
            return this.commitSnapshot(this.buildBody(), true)!
          }
          case 'display':
          case 'copy':
            return await this.handleCopy(request.codeId, request.browserIndex, request.linkRevision)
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
      this.active.ready = false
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
