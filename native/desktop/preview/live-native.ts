// Local desktop sharing and protocol-bridge callback coordinator for GPUI `--live` mode.
// Reuses ClientNativePluginHost, protocol-bridge, manifest verification primitives, and
// RemoteDesktopHostService with strict official Ed25519 signature re-verification on every
// read/start/callback, zero constructor I/O, no persisted sharing toggle, no dev/env binary
// overrides, no auto-download/auto-enable, and immediate synchronous cutoff on stop, unbind,
// permission loss, helper failure, or shutdown.
import { lstat, readFile } from 'node:fs/promises'
import { hostname } from 'node:os'
import { isAbsolute, join } from 'node:path'
import process from 'node:process'
import { isDeepStrictEqual } from 'node:util'
import type { HostToMain } from '@shared/host-control'
import { writeLog, type LogLevel } from '@shared/log/process-log'
import {
  compareNativePluginVersions,
  isNativePluginCompatible,
  isSafeNativeBinaryName,
  PROTOCOL_BRIDGE_PLUGIN_ID,
  REMOTE_DESKTOP_PLUGIN_ID,
  type NativePluginId,
  type NativePluginInstallProgress,
  type NativePluginManifestEntry,
  type NativePluginRunState,
  type SignedNativePluginChannelManifest,
  type SignedReleaseManifest,
} from '@shared/native-plugins'
import { PortRequestError } from '@shared/port-rpc'
import type { Platform } from '@shared/platform'
import { protocolBridgeFile, type ProtocolBridgeFailureCode } from '@shared/protocol-bridge'
import { normalizeDeviceName } from '@shared/remote/device'
import {
  REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
  type RemoteDesktopIndicatorState,
  type RemoteDesktopMode,
  type RemoteDesktopSettings,
} from '@shared/remote-desktop'
import { version as PACKAGE_VERSION } from '../../../package.json'
import type { AgentHost } from '../../../src/agent-host/host'
import { isInside } from '../../../src/agent-host/paths'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import {
  ClientNativePluginHost,
  createRemoteDesktopManifestEntry,
  DEFAULT_REMOTE_DESKTOP_VERSION,
  type NativePluginDriver,
  type NativePluginLogger,
} from '../../../src/host-services/native-plugins/host'
import {
  fetchSignedChannelManifest,
  fetchSignedReleaseManifest,
  isSafeVersionSegment,
  MAX_NATIVE_BINARY_BYTES,
  NativePluginError,
  pluginBinaryPath,
  selectCompatibleChannelRelease,
  verifyChannelManifest,
  verifyEntryBinarySignature,
  verifyInstalledBinary,
  verifyReleaseManifest,
  type DownloadRouteOptions,
  type NativePluginFetcher,
} from '../../../src/host-services/native-plugins/manifest'
import {
  createProtocolBridgeManifestEntry,
  PROTOCOL_BRIDGE_VERSION,
  registerProtocolBridge,
} from '../../../src/host-services/native-plugins/protocol-bridge'
import {
  RemoteDesktopHostService,
  type RemoteDesktopCaller,
} from '../../../src/host-services/remote-desktop/host-service'
import type { RemoteDesktopPluginBridge } from '../../../src/host-services/remote-desktop/plugin-bridge'
import type { RemoteServer } from '../../../src/remote-host/server'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const NATIVE_PLUGINS_DIR = 'native-plugins'
const REGISTRY_FILE = 'registry.json'
// Leading dot keeps the cached raw signed manifest preserved by pruneOldVersions() while
// staying inside `<baseDir>/<pluginId>` so uninstall cleans it automatically.
const SIGNED_MANIFEST_CACHE_FILE = '.signed-manifest.json'
const PROTOCOL_BRIDGE_PROTOCOL_VERSION = 1
const PLACEHOLDER_SHA256 = '0'.repeat(64)
const SHA256_HEX_RE = /^[0-9a-f]{64}$/
const MAX_CONTROLLER_CHARS = 128

const STATUS_KEYS = new Set(['action'])
const INSTALL_KEYS = new Set(['action', 'confirmed', 'revision'])
const START_KEYS = new Set(['action', 'confirmed', 'revision'])
const STOP_KEYS = new Set(['action'])
const CANCEL_KEYS = new Set(['action'])

const OFFICIAL_REMOTE_DESKTOP_PERMISSIONS: ReadonlySet<string> = new Set([
  'remote.hosts',
  'remote.stream',
  'desktop.control',
])

const LOCAL_CALLER: RemoteDesktopCaller = {
  kind: 'local',
  deviceId: 'local',
  deviceName: 'This computer',
  via: 'local',
  role: 'owner',
}

const SILENT_PLUGIN_LOGGER: NativePluginLogger = {
  info: () => {},
  warn: () => {},
  error: () => {},
}

export type ProtocolBridgeCallHost = Pick<
  AgentHost,
  'protocolBridgeResult' | 'protocolBridgeProgress'
>

export type WireSharingState = 'off' | 'installing' | 'starting' | 'ready' | 'sharing' | 'failed'

export type WireProviderBridgeState = 'idle' | 'installing' | 'ready' | 'failed'

export type WireSharingReason =
  | 'unsupported'
  | 'not_installed'
  | 'not_listening'
  | 'offline'
  | 'permissions_required'
  | 'version_mismatch'
  | 'signature_invalid'
  | 'verification_failed'
  | 'install_failed'
  | 'download_failed'

export interface WireSharingSnapshot {
  revision: number
  supported: boolean
  listening: boolean
  installed: boolean
  enabled: boolean
  permissionsReady: boolean
  viewerCount: number
  controller?: string
  mode?: RemoteDesktopMode
  state: WireSharingState
  progress?: number
  reason?: WireSharingReason
}

export interface WireProviderBridgeSnapshot {
  revision: number
  supported: boolean
  installed: boolean
  version: string
  state: WireProviderBridgeState
  progress?: number
  reason?: WireSharingReason
}

export type NativeLogCode =
  | 'sharing_profile_invalid'
  | 'sharing_registry_corrupt'
  | 'sharing_manifest_invalid'
  | 'sharing_install_failed'
  | 'sharing_install_aborted'
  | 'sharing_disable_failed'
  | 'sharing_start_failed'
  | 'sharing_permissions_missing'
  | 'sharing_version_mismatch'
  | 'sharing_helper_crashed'
  | 'sharing_stop_failed'
  | 'protocol_bridge_not_installed'
  | 'protocol_bridge_untrusted'
  | 'protocol_bridge_integrity_failed'
  | 'protocol_bridge_version_mismatch'
  | 'protocol_bridge_install_failed'
  | 'protocol_bridge_install_aborted'
  | 'protocol_bridge_disable_failed'

export type NativeLogWriter = (level: LogLevel, source: 'sharing', code: NativeLogCode) => void

export interface LiveNativeOptions {
  platform?: NodeJS.Platform
  arch?: string
  appVersion?: string
  fetcher?: NativePluginFetcher
  keys?: readonly string[]
  bridge?: RemoteDesktopPluginBridge
  now?: () => number
  hostName?: () => string
  writeLog?: NativeLogWriter
  protocolBridgeVersion?: string
  hostProtocolVersion?: (id: NativePluginId) => number | null
  /** Test-only hook to simulate a failure when disabling the plugin after install. */
  disableAfterInstall?: (host: ClientNativePluginHost) => Promise<void>
}

type SnapshotBody = Omit<WireSharingSnapshot, 'revision'>
type ProviderBridgeSnapshotBody = Omit<WireProviderBridgeSnapshot, 'revision'>

type ParsedSharingRequest =
  | { action: 'status' }
  | { action: 'install'; revision: number }
  | { action: 'start'; revision: number }
  | { action: 'stop' }

type ParsedProviderBridgeRequest =
  { action: 'status' } | { action: 'install'; revision: number } | { action: 'cancel' }

type ActiveInstallKind = 'remote-desktop' | 'protocol-bridge'

type CachedSignedManifest = SignedNativePluginChannelManifest | SignedReleaseManifest

type ComponentFailureReason = 'signature_invalid' | 'verification_failed' | 'version_mismatch'

interface VerifiedInstalledComponent {
  version: string
  binaryName: string
  binaryPath: string
  sha256: string
  sizeBytes: number
  permissions: readonly string[]
}

type DiskInspectionResult =
  | { kind: 'ok'; component: VerifiedInstalledComponent }
  | { kind: 'missing' }
  | { kind: 'corrupt'; reason: ComponentFailureReason }

interface PendingBridgeCall {
  settle(answer: {
    path: string | null
    error: { code: ProtocolBridgeFailureCode; message: string } | null
  }): void
}

function defaultLogWriter(level: LogLevel, source: 'sharing', code: NativeLogCode): void {
  writeLog(level, source, code)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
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

function parseSharingRequest(data: unknown): ParsedSharingRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'status':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'status' }
    case 'install':
      checkAllowedKeys(data, INSTALL_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'install', revision: requirePositiveInt(data.revision) }
    case 'start':
      checkAllowedKeys(data, START_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'start', revision: requirePositiveInt(data.revision) }
    case 'stop':
      checkAllowedKeys(data, STOP_KEYS)
      return { action: 'stop' }
    default:
      throw new PreviewError('invalid_request')
  }
}

function parseProviderBridgeRequest(data: unknown): ParsedProviderBridgeRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'status':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'status' }
    case 'install':
      checkAllowedKeys(data, INSTALL_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'install', revision: requirePositiveInt(data.revision) }
    case 'cancel':
      checkAllowedKeys(data, CANCEL_KEYS)
      return { action: 'cancel' }
    default:
      throw new PreviewError('invalid_request')
  }
}

function sanitizeLabel(raw: unknown, maxChars: number): string | undefined {
  if (typeof raw !== 'string') return undefined
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned) return undefined
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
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

function isRemoteDesktopPlatformSupported(platform: NodeJS.Platform, arch: string): boolean {
  return (platform === 'darwin' || platform === 'win32') && (arch === 'arm64' || arch === 'x64')
}

function expectedRemoteDesktopBinaryName(platform: NodeJS.Platform): string {
  return platform === 'win32' ? 'kettu-remote-desktop.exe' : 'kettu-remote-desktop'
}

function isAbortError(error: unknown): boolean {
  if (error instanceof DOMException && error.name === 'AbortError') return true
  if (error instanceof Error && error.name === 'AbortError') return true
  return false
}

// Reject symlinks, junctions, and hardlinks under the managed native-plugins tree so binaries,
// registry.json, and cached signed manifests cannot be redirected outside the locked profile.
async function checkSafePath(
  filePath: string,
  kind: 'dir' | 'file',
): Promise<'ok' | 'missing' | 'unsafe'> {
  const info = await lstat(filePath).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    return 'error' as const
  })
  if (info === null) return 'missing'
  if (info === 'error') return 'unsafe'
  if (info.isSymbolicLink()) return 'unsafe'
  if (kind === 'dir') return info.isDirectory() ? 'ok' : 'unsafe'
  return info.isFile() && info.nlink === 1 ? 'ok' : 'unsafe'
}

function wrapAbortableStream(
  stream: ReadableStream<Uint8Array>,
  signal: AbortSignal,
): ReadableStream<Uint8Array> {
  const reader = stream.getReader()
  const onAbort = (): void => {
    void reader.cancel().catch(() => {})
  }
  signal.addEventListener('abort', onAbort, { once: true })
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      if (signal.aborted) {
        await reader.cancel().catch(() => {})
        controller.error(new DOMException('Install aborted', 'AbortError'))
        return
      }
      const next = await reader.read()
      if (signal.aborted) {
        await reader.cancel().catch(() => {})
        controller.error(new DOMException('Install aborted', 'AbortError'))
        return
      }
      if (next.done) {
        signal.removeEventListener('abort', onAbort)
        controller.close()
        return
      }
      controller.enqueue(next.value)
    },
    async cancel(reason) {
      signal.removeEventListener('abort', onAbort)
      await reader.cancel(reason).catch(() => {})
    },
  })
}

function raceWithAbort<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) {
    return Promise.reject(new DOMException('Install aborted', 'AbortError'))
  }
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => {
      reject(new DOMException('Install aborted', 'AbortError'))
    }
    signal.addEventListener('abort', onAbort, { once: true })
    promise.then(
      (value) => {
        signal.removeEventListener('abort', onAbort)
        resolve(value)
      },
      (error) => {
        signal.removeEventListener('abort', onAbort)
        reject(error)
      },
    )
  })
}

function mapRunStateFailureToReason(runState: NativePluginRunState): WireSharingReason | null {
  if (runState.state !== 'failed') return null
  switch (runState.reason) {
    case 'protocol':
      return 'version_mismatch'
    case 'untrusted':
      return 'signature_invalid'
    case 'missing':
      return 'not_installed'
    case 'crashed':
      return 'install_failed'
  }
}

function mapInstallErrorToReason(error: unknown): WireSharingReason {
  if (error instanceof NativePluginError) {
    switch (error.code) {
      case 'untrusted':
        return 'signature_invalid'
      case 'integrity':
        return 'verification_failed'
      case 'network':
        return 'offline'
      case 'invalid':
        return 'version_mismatch'
      case 'not_found':
      case 'io':
        return 'install_failed'
    }
  }
  return 'install_failed'
}

function mapStartErrorToReason(error: unknown, runState?: NativePluginRunState): WireSharingReason {
  const fromRunState = runState ? mapRunStateFailureToReason(runState) : null
  if (fromRunState && fromRunState !== 'install_failed') {
    return fromRunState
  }
  if (error instanceof PortRequestError) {
    if (
      error.code === 'conflict' ||
      (isRecord(error.data) && error.data.reason === 'version_mismatch')
    ) {
      return 'version_mismatch'
    }
    if (error.code === 'forbidden') return 'permissions_required'
    if (error.code === 'unsupported') return 'unsupported'
  }
  if (error instanceof NativePluginError) {
    return mapInstallErrorToReason(error)
  }
  return fromRunState ?? 'install_failed'
}

function validateVerifiedEntryCompatibility(
  entry: NativePluginManifestEntry,
  pluginId: typeof REMOTE_DESKTOP_PLUGIN_ID | typeof PROTOCOL_BRIDGE_PLUGIN_ID,
  installedVersion: string,
  options: {
    appVersion: string
    expectedBinaryName: string
    hostProtocolVersion: number | null
    pinnedProtocolBridgeVersion: string
  },
): { ok: true; entry: NativePluginManifestEntry } | { ok: false; reason: ComponentFailureReason } {
  if (entry.id !== pluginId) {
    return { ok: false, reason: 'signature_invalid' }
  }
  if (!entry.official || entry.sha256.toLowerCase() === PLACEHOLDER_SHA256) {
    return { ok: false, reason: 'signature_invalid' }
  }
  if (entry.version !== installedVersion) {
    return { ok: false, reason: 'version_mismatch' }
  }
  if (entry.binaryName !== options.expectedBinaryName) {
    return { ok: false, reason: 'verification_failed' }
  }

  if (pluginId === PROTOCOL_BRIDGE_PLUGIN_ID) {
    if (entry.version !== options.pinnedProtocolBridgeVersion) {
      return { ok: false, reason: 'version_mismatch' }
    }
    if (
      PROTOCOL_BRIDGE_PROTOCOL_VERSION < entry.minProtocolVersion ||
      PROTOCOL_BRIDGE_PROTOCOL_VERSION > entry.maxProtocolVersion
    ) {
      return { ok: false, reason: 'version_mismatch' }
    }
  } else {
    if (
      typeof options.hostProtocolVersion === 'number' &&
      (options.hostProtocolVersion < entry.minProtocolVersion ||
        options.hostProtocolVersion > entry.maxProtocolVersion)
    ) {
      return { ok: false, reason: 'version_mismatch' }
    }
    if (
      entry.minKettuVersion &&
      options.appVersion &&
      options.appVersion !== '0.0.0' &&
      compareNativePluginVersions(options.appVersion, entry.minKettuVersion) < 0
    ) {
      return { ok: false, reason: 'version_mismatch' }
    }
  }

  return { ok: true, entry }
}

function matchCachedSignedManifest(
  raw: unknown,
  pluginId: typeof REMOTE_DESKTOP_PLUGIN_ID | typeof PROTOCOL_BRIDGE_PLUGIN_ID,
  installedVersion: string,
  options: {
    keys?: readonly string[]
    appVersion: string
    platform: NodeJS.Platform
    arch: string
    expectedBinaryName: string
    hostProtocolVersion: number | null
    pinnedProtocolBridgeVersion: string
  },
): { ok: true; entry: NativePluginManifestEntry } | { ok: false; reason: ComponentFailureReason } {
  if (!isRecord(raw)) {
    return { ok: false, reason: 'signature_invalid' }
  }

  // Independent signed channel manifest (schema v2).
  if (raw.schemaVersion === 2) {
    const verified = verifyChannelManifest(raw, {
      keys: options.keys,
      expectedPluginId: pluginId,
    })
    if (!verified.ok) {
      return {
        ok: false,
        reason: verified.reason === 'untrusted' ? 'signature_invalid' : 'verification_failed',
      }
    }
    const candidates = verified.manifest.releases.filter(
      (entry) =>
        entry.id === pluginId &&
        isNativePluginCompatible(entry, options.platform, options.arch, { headlessOnly: false }),
    )
    const exact = candidates.find((entry) => entry.version === installedVersion)
    if (!exact) {
      return { ok: false, reason: 'version_mismatch' }
    }
    return validateVerifiedEntryCompatibility(exact, pluginId, installedVersion, options)
  }

  // Release-scoped signed manifest (v1). Protocol bridge may reuse an official release manifest
  // from an earlier Kettu version when the pinned bridge version did not change; RD requires
  // matching kettuVersion.
  if (Object.hasOwn(raw, 'kettuVersion') || Object.hasOwn(raw, 'plugins')) {
    const verified = verifyReleaseManifest(raw, {
      keys: options.keys,
      ...(pluginId === REMOTE_DESKTOP_PLUGIN_ID
        ? { expectedKettuVersion: options.appVersion }
        : {}),
    })
    if (!verified.ok) {
      if (verified.reason === 'untrusted') return { ok: false, reason: 'signature_invalid' }
      if (verified.reason === 'version_mismatch') return { ok: false, reason: 'version_mismatch' }
      return { ok: false, reason: 'verification_failed' }
    }
    const matching = verified.manifest.plugins.find(
      (entry) =>
        entry.id === pluginId &&
        isNativePluginCompatible(entry, options.platform, options.arch, { headlessOnly: false }),
    )
    if (!matching) {
      return { ok: false, reason: 'version_mismatch' }
    }
    return validateVerifiedEntryCompatibility(matching, pluginId, installedVersion, options)
  }

  return { ok: false, reason: 'signature_invalid' }
}

export class LiveNative {
  private readonly platform: NodeJS.Platform
  private readonly arch: string
  private readonly appVersion: string
  private readonly supported: boolean
  private readonly bridgeSupported: boolean
  private readonly protocolBridgeVersion: string
  private readonly now: () => number
  private readonly logWriter: NativeLogWriter
  private readonly hostProtocolVersionFn: (id: NativePluginId) => number | null

  private closed = false
  private closingPromise: Promise<void> | null = null

  private pluginHost: ClientNativePluginHost | null = null
  private pluginHostReady: Promise<void> | null = null
  private remoteDesktop: RemoteDesktopHostService | null = null
  private remoteDesktopDriver: NativePluginDriver | null = null
  private unsubRunState: (() => void) | null = null

  private attachedRouter: RemoteServer['dataLaneRouter'] | null = null
  private attachmentToken = 0
  private unregisterDataLane: (() => void) | null = null

  // In-memory only: always off on launch, never persisted to settings.json or registry.json.
  private sharingEnabled = false
  private phase: WireSharingState = 'off'
  private installProgress: number | undefined
  private failureReason: WireSharingReason | undefined
  private verifiedRemoteDesktop: VerifiedInstalledComponent | null = null
  private diskReason: ComponentFailureReason | undefined

  private operationGen = 0
  private activeInstallKind: ActiveInstallKind | null = null
  private installAbort: AbortController | null = null
  private installInFlight: Promise<void> | null = null
  private startInFlight: Promise<void> | null = null
  private teardownQueue: Promise<void> = Promise.resolve()

  private revision = 0
  private lastBody: SnapshotBody | null = null
  private suppressEmit = false
  private readonly subscribers = new Set<(snapshot: WireSharingSnapshot) => void>()

  // Independent state for the official protocol-bridge installer (`providerBridge` service).
  private bridgePhase: WireProviderBridgeState = 'idle'
  private bridgeInstallProgress: number | undefined
  private bridgeFailureReason: WireSharingReason | undefined
  private verifiedProtocolBridge: VerifiedInstalledComponent | null = null
  private bridgeDiskReason: ComponentFailureReason | undefined
  private bridgeOperationGen = 0
  private bridgeInstallAbort: AbortController | null = null
  private bridgeInstallInFlight: Promise<void> | null = null
  private bridgeRevision = 0
  private lastBridgeBody: ProviderBridgeSnapshotBody | null = null
  private readonly bridgeSubscribers = new Set<(snapshot: WireProviderBridgeSnapshot) => void>()

  private readonly pendingBridgeCalls = new Set<PendingBridgeCall>()

  constructor(
    private readonly profile: string,
    private readonly settings: Pick<LiveSettings, 'snapshot'>,
    private readonly options: LiveNativeOptions = {},
  ) {
    // Pure in-memory initialization: strictly zero filesystem, network, or subprocess I/O.
    this.platform = options.platform ?? process.platform
    this.arch = options.arch ?? process.arch
    this.appVersion = options.appVersion ?? PACKAGE_VERSION
    this.supported = isRemoteDesktopPlatformSupported(this.platform, this.arch)
    this.protocolBridgeVersion = options.protocolBridgeVersion ?? PROTOCOL_BRIDGE_VERSION
    this.bridgeSupported = isNativePluginCompatible(
      createProtocolBridgeManifestEntry(this.appVersion, this.platform, this.arch),
      this.platform,
      this.arch,
    )
    this.now = options.now ?? Date.now
    this.logWriter = options.writeLog ?? defaultLogWriter
    this.hostProtocolVersionFn =
      options.hostProtocolVersion ??
      ((id) => (id === REMOTE_DESKTOP_PLUGIN_ID ? REMOTE_DESKTOP_IPC_PROTOCOL_VERSION : null))
  }

  private nativePluginsDir(): string {
    return join(validateProfileRoot(this.profile), NATIVE_PLUGINS_DIR)
  }

  private signedManifestCachePath(
    pluginId: typeof REMOTE_DESKTOP_PLUGIN_ID | typeof PROTOCOL_BRIDGE_PLUGIN_ID,
  ): string {
    return join(this.nativePluginsDir(), pluginId, SIGNED_MANIFEST_CACHE_FILE)
  }

  private downloadRoute(): DownloadRouteOptions {
    const snap = this.settings.snapshot()
    return {
      downloadSource: snap.updates.source,
      cloudEnabled: snap.cloud.enabled,
    }
  }

  private remoteDesktopSettings(): RemoteDesktopSettings {
    const snap = this.settings.snapshot().remoteDesktop
    return {
      enabled: this.sharingEnabled,
      smartModifierMap: snap.smartModifierMap,
      autoLockOnDisconnect: snap.autoLockOnDisconnect,
      defaultQuality: snap.defaultQuality,
    }
  }

  private resolveHostName(): string {
    const configured = this.settings.snapshot().remote.name?.trim()
    if (configured) return configured
    const raw = (this.options.hostName ?? hostname)()
    return normalizeDeviceName(raw) ?? 'Kettu'
  }

  private activeInstallSignal(): AbortSignal | undefined {
    if (this.activeInstallKind === 'remote-desktop') return this.installAbort?.signal
    if (this.activeInstallKind === 'protocol-bridge') return this.bridgeInstallAbort?.signal
    return undefined
  }

  private createAbortableFetcher(): NativePluginFetcher {
    const baseFetcher: NativePluginFetcher =
      this.options.fetcher ?? ((url, init) => fetch(url, init))
    return async (url, init) => {
      const activeSignal = this.activeInstallSignal()
      if (activeSignal?.aborted || this.closed) {
        throw new DOMException('Install aborted', 'AbortError')
      }
      const signal =
        activeSignal && init?.signal && init.signal !== activeSignal
          ? AbortSignal.any([init.signal, activeSignal])
          : (activeSignal ?? init?.signal)
      const response = await baseFetcher(url, {
        ...(init?.headers ? { headers: init.headers } : {}),
        ...(signal ? { signal } : {}),
      })
      if (!activeSignal) return response
      if (activeSignal.aborted || this.closed) {
        await response.body?.cancel().catch(() => {})
        throw new DOMException('Install aborted', 'AbortError')
      }
      return {
        ok: response.ok,
        status: response.status,
        ...(response.headers ? { headers: response.headers } : {}),
        arrayBuffer: () => raceWithAbort(response.arrayBuffer(), activeSignal),
        text: () => raceWithAbort(response.text(), activeSignal),
        body: response.body ? wrapAbortableStream(response.body, activeSignal) : response.body,
      }
    }
  }

  private ensureRemoteDesktopService(): RemoteDesktopHostService {
    if (this.remoteDesktop) return this.remoteDesktop
    const service = new RemoteDesktopHostService({
      supported: this.supported,
      platform: this.platform,
      getSettings: () => this.remoteDesktopSettings(),
      // Remote agent desktop automation is strictly disabled in GPUI local desktop sharing.
      getComputerUseEnabled: () => false,
      getAllowRemoteAgentAutomation: () => false,
      getHostName: () => this.resolveHostName(),
      getInstalledBinary: () => ({
        installed: this.verifiedRemoteDesktop !== null,
        enabled: this.sharingEnabled && this.verifiedRemoteDesktop !== null,
        binaryPath: this.verifiedRemoteDesktop?.binaryPath ?? null,
        version: this.verifiedRemoteDesktop?.version,
        permissions: this.verifiedRemoteDesktop?.permissions,
      }),
      hasPermission: (permission) =>
        this.sharingEnabled &&
        this.verifiedRemoteDesktop !== null &&
        this.verifiedRemoteDesktop.permissions.includes(permission),
      onIndicatorChange: () => {
        this.handleRemoteDesktopRuntimeUpdate()
      },
      socketDir: join(this.nativePluginsDir(), '.sockets'),
      ...(this.options.bridge ? { bridge: this.options.bridge } : {}),
      log: SILENT_PLUGIN_LOGGER,
    })
    const driver = service.createNativePluginDriver()
    this.unsubRunState =
      driver.onRunStateChange?.((runState) => {
        this.handleHelperRunState(runState)
      }) ?? null
    this.remoteDesktop = service
    this.remoteDesktopDriver = driver
    return service
  }

  private async ensurePluginHostReady(): Promise<ClientNativePluginHost> {
    const baseDir = this.nativePluginsDir()
    const baseCheck = await checkSafePath(baseDir, 'dir')
    if (baseCheck === 'unsafe') {
      this.logWriter('warn', 'sharing', 'sharing_profile_invalid')
      throw new PreviewError('operation_restricted')
    }
    const regCheck = await checkSafePath(join(baseDir, REGISTRY_FILE), 'file')
    if (regCheck === 'unsafe') {
      this.logWriter('warn', 'sharing', 'sharing_profile_invalid')
      throw new PreviewError('operation_restricted')
    }

    if (!this.pluginHost) {
      const rdService = this.ensureRemoteDesktopService()
      const rdEntry = createRemoteDesktopManifestEntry(
        DEFAULT_REMOTE_DESKTOP_VERSION,
        this.platform,
        this.arch,
      )
      // Restrict catalog strictly to Remote Desktop and Protocol Bridge.
      // Return empty string (non-nullish) from bundledSource so ClientNativePluginHost never
      // falls back to KETTU_REMOTE_DESKTOP_BIN or unverified local dev binaries.
      const host = new ClientNativePluginHost({
        baseDir,
        appVersion: this.appVersion,
        platform: this.platform,
        arch: this.arch,
        headlessOnly: false,
        route: () => this.downloadRoute(),
        keys: this.options.keys,
        fetcher: this.createAbortableFetcher(),
        bundledSource: () => '',
        legacyDynamicIslandEnabled: () => false,
        initialCatalog: [rdEntry],
        channelPluginIds: [REMOTE_DESKTOP_PLUGIN_ID],
        hostProtocolVersion: (id) => this.hostProtocolVersionFn(id),
        log: SILENT_PLUGIN_LOGGER,
        now: this.now,
      })
      registerProtocolBridge(host, {
        appVersion: this.appVersion,
        platform: this.platform,
        arch: this.arch,
      })
      host.registerDriver(this.remoteDesktopDriver ?? rdService.createNativePluginDriver())
      this.pluginHost = host
    }

    if (!this.pluginHostReady) {
      const host = this.pluginHost
      this.pluginHostReady = (async () => {
        await host.init()
        // Scrub any pre-existing on-disk enabled=true so a prior/external registry flag can
        // never persist or auto-enable Remote Desktop or Protocol Bridge.
        if (host.isEnabled(REMOTE_DESKTOP_PLUGIN_ID)) {
          await host.setEnabled(REMOTE_DESKTOP_PLUGIN_ID, false)
        }
        if (host.isEnabled(PROTOCOL_BRIDGE_PLUGIN_ID)) {
          await host.setEnabled(PROTOCOL_BRIDGE_PLUGIN_ID, false)
        }
      })().catch((error) => {
        this.pluginHostReady = null
        throw error
      })
    }
    await this.pluginHostReady
    return this.pluginHost
  }

  private async writeCachedSignedManifest(
    pluginId: typeof REMOTE_DESKTOP_PLUGIN_ID | typeof PROTOCOL_BRIDGE_PLUGIN_ID,
    manifest: CachedSignedManifest,
  ): Promise<void> {
    const manifestPath = this.signedManifestCachePath(pluginId)
    const pluginDir = join(this.nativePluginsDir(), pluginId)
    const dirCheck = await checkSafePath(pluginDir, 'dir')
    if (dirCheck === 'unsafe') {
      throw new PreviewError('operation_restricted')
    }
    const fileCheck = await checkSafePath(manifestPath, 'file')
    if (fileCheck === 'unsafe') {
      throw new PreviewError('operation_restricted')
    }
    const tmpCheck = await checkSafePath(`${manifestPath}.tmp`, 'file')
    if (tmpCheck === 'unsafe') {
      throw new PreviewError('operation_restricted')
    }
    await writeFileAtomic(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`, 0o600)
  }

  private async verifyRegistryDisabledOnDisk(
    pluginId: typeof REMOTE_DESKTOP_PLUGIN_ID | typeof PROTOCOL_BRIDGE_PLUGIN_ID,
  ): Promise<boolean> {
    const registryPath = join(this.nativePluginsDir(), REGISTRY_FILE)
    const regCheck = await checkSafePath(registryPath, 'file')
    if (regCheck !== 'ok') return false
    const read = await readJsonFile(registryPath)
    if (read.kind !== 'ok' || !isRecord(read.value) || !isRecord(read.value.plugins)) return false
    const entry = read.value.plugins[pluginId]
    return isRecord(entry) && entry.enabled === false
  }

  /**
   * Read-only cryptographic verification of an installed native component on disk.
   * Never trusts mutable `registry.json` alone: requires a cached official Ed25519-signed
   * manifest in `<profile>/native-plugins/<pluginId>/.signed-manifest.json`, re-verifies its
   * signature via `verifyChannelManifest` / `verifyReleaseManifest`, validates id, official flag,
   * version, binary filename, host IPC protocol range, minKettuVersion, size, SHA-256, and
   * optional entry Ed25519 binary signature against the actual file bytes on disk.
   */
  private async inspectInstalledComponent(
    pluginId: typeof REMOTE_DESKTOP_PLUGIN_ID | typeof PROTOCOL_BRIDGE_PLUGIN_ID,
  ): Promise<DiskInspectionResult> {
    let baseDir: string
    try {
      baseDir = this.nativePluginsDir()
    } catch {
      this.logWriter('warn', 'sharing', 'sharing_profile_invalid')
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const baseCheck = await checkSafePath(baseDir, 'dir')
    if (baseCheck === 'missing') return { kind: 'missing' }
    if (baseCheck === 'unsafe') {
      this.logWriter('warn', 'sharing', 'sharing_profile_invalid')
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const registryPath = join(baseDir, REGISTRY_FILE)
    const regCheck = await checkSafePath(registryPath, 'file')
    if (regCheck === 'missing') return { kind: 'missing' }
    if (regCheck === 'unsafe') {
      this.logWriter('warn', 'sharing', 'sharing_profile_invalid')
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const read = await readJsonFile(registryPath)
    if (read.kind === 'missing') return { kind: 'missing' }
    if (read.kind !== 'ok' || !isRecord(read.value) || read.value.version !== 1) {
      this.logWriter('warn', 'sharing', 'sharing_registry_corrupt')
      return { kind: 'corrupt', reason: 'verification_failed' }
    }
    const plugins = read.value.plugins
    if (!isRecord(plugins)) {
      this.logWriter('warn', 'sharing', 'sharing_registry_corrupt')
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const entry = plugins[pluginId]
    if (!isRecord(entry) || entry.installed !== true) {
      return { kind: 'missing' }
    }

    const version = entry.version
    const binaryName = entry.binaryName
    const sha256 = entry.sha256
    const sizeBytes = entry.sizeBytes

    if (
      !isSafeVersionSegment(version) ||
      !isSafeNativeBinaryName(binaryName) ||
      typeof sha256 !== 'string' ||
      !SHA256_HEX_RE.test(sha256.toLowerCase()) ||
      sha256.toLowerCase() === PLACEHOLDER_SHA256 ||
      typeof sizeBytes !== 'number' ||
      !Number.isSafeInteger(sizeBytes) ||
      sizeBytes <= 0 ||
      sizeBytes > MAX_NATIVE_BINARY_BYTES
    ) {
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const expectedBinary =
      pluginId === REMOTE_DESKTOP_PLUGIN_ID
        ? expectedRemoteDesktopBinaryName(this.platform)
        : protocolBridgeFile(this.platform as Platform)
    if (binaryName !== expectedBinary) {
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const pluginDir = join(baseDir, pluginId)
    const versionDir = join(pluginDir, version)
    let binaryPath: string
    try {
      binaryPath = pluginBinaryPath(baseDir, pluginId, version, binaryName)
    } catch {
      return { kind: 'corrupt', reason: 'verification_failed' }
    }
    if (!isInside(binaryPath, pluginDir, process.platform)) {
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    const pluginDirCheck = await checkSafePath(pluginDir, 'dir')
    if (pluginDirCheck === 'missing') return { kind: 'missing' }
    if (pluginDirCheck === 'unsafe') return { kind: 'corrupt', reason: 'verification_failed' }

    const versionDirCheck = await checkSafePath(versionDir, 'dir')
    if (versionDirCheck === 'missing') return { kind: 'missing' }
    if (versionDirCheck === 'unsafe') return { kind: 'corrupt', reason: 'verification_failed' }

    const fileCheck = await checkSafePath(binaryPath, 'file')
    if (fileCheck === 'missing') return { kind: 'missing' }
    if (fileCheck === 'unsafe') return { kind: 'corrupt', reason: 'verification_failed' }

    // Re-verify the cached official Ed25519-signed manifest instead of trusting mutable registry.json.
    const manifestPath = join(pluginDir, SIGNED_MANIFEST_CACHE_FILE)
    const manifestCheck = await checkSafePath(manifestPath, 'file')
    if (manifestCheck !== 'ok') {
      this.logWriter('warn', 'sharing', 'sharing_manifest_invalid')
      return { kind: 'corrupt', reason: 'signature_invalid' }
    }
    const manifestRead = await readJsonFile(manifestPath)
    if (manifestRead.kind !== 'ok') {
      this.logWriter('warn', 'sharing', 'sharing_manifest_invalid')
      return { kind: 'corrupt', reason: 'signature_invalid' }
    }

    const matched = matchCachedSignedManifest(manifestRead.value, pluginId, version, {
      keys: this.options.keys,
      appVersion: this.appVersion,
      platform: this.platform,
      arch: this.arch,
      expectedBinaryName: expectedBinary,
      hostProtocolVersion: this.hostProtocolVersionFn(pluginId),
      pinnedProtocolBridgeVersion: this.protocolBridgeVersion,
    })
    if (!matched.ok) {
      this.logWriter(
        'warn',
        'sharing',
        matched.reason === 'version_mismatch'
          ? 'sharing_version_mismatch'
          : 'sharing_manifest_invalid',
      )
      return { kind: 'corrupt', reason: matched.reason }
    }

    const signedEntry = matched.entry
    if (
      signedEntry.sha256.toLowerCase() !== sha256.toLowerCase() ||
      signedEntry.sizeBytes !== sizeBytes
    ) {
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    // Verify the actual on-disk binary against the signed manifest entry's digest and size.
    const verified = await verifyInstalledBinary(
      binaryPath,
      signedEntry.sha256.toLowerCase(),
      signedEntry.sizeBytes,
    )
    if (!verified.ok) {
      return { kind: 'corrupt', reason: 'verification_failed' }
    }

    // If the signed manifest carries an entry-level Ed25519 binary signature, re-verify it too.
    if (signedEntry.signature) {
      try {
        const bytes = await readFile(binaryPath)
        const sigOk = verifyEntryBinarySignature(
          signedEntry.binaryName,
          bytes,
          signedEntry.signature,
          this.options.keys,
        )
        if (!sigOk) {
          return { kind: 'corrupt', reason: 'signature_invalid' }
        }
      } catch {
        return { kind: 'corrupt', reason: 'verification_failed' }
      }
    }

    const grantedPermissions =
      pluginId === REMOTE_DESKTOP_PLUGIN_ID
        ? (signedEntry.permissions ?? []).filter((perm) =>
            OFFICIAL_REMOTE_DESKTOP_PERMISSIONS.has(perm),
          )
        : []

    return {
      kind: 'ok',
      component: {
        version: signedEntry.version,
        binaryName: signedEntry.binaryName,
        binaryPath,
        sha256: verified.sha256,
        sizeBytes: verified.sizeBytes,
        permissions: grantedPermissions,
      },
    }
  }

  private async refreshInstalledStateFromDisk(): Promise<void> {
    if (!this.supported) {
      this.verifiedRemoteDesktop = null
      this.diskReason = undefined
      return
    }
    const inspected = await this.inspectInstalledComponent(REMOTE_DESKTOP_PLUGIN_ID)
    const isDiskFailure =
      this.phase === 'failed' &&
      (this.failureReason === 'not_installed' ||
        this.failureReason === 'signature_invalid' ||
        this.failureReason === 'verification_failed' ||
        this.failureReason === 'version_mismatch')
    if (inspected.kind === 'ok') {
      this.verifiedRemoteDesktop = inspected.component
      this.diskReason = undefined
      if (isDiskFailure) {
        this.phase = 'off'
        this.failureReason = undefined
      }
    } else if (inspected.kind === 'missing') {
      this.verifiedRemoteDesktop = null
      this.diskReason = undefined
      if (isDiskFailure && this.failureReason !== 'not_installed') {
        this.phase = 'off'
        this.failureReason = undefined
      }
    } else {
      this.verifiedRemoteDesktop = null
      this.diskReason = inspected.reason
      if (isDiskFailure) {
        this.failureReason = inspected.reason
      }
    }
  }

  private async refreshProtocolBridgeStateFromDisk(): Promise<void> {
    if (!this.bridgeSupported) {
      this.verifiedProtocolBridge = null
      this.bridgeDiskReason = undefined
      return
    }
    const inspected = await this.inspectInstalledComponent(PROTOCOL_BRIDGE_PLUGIN_ID)
    const isDiskFailure =
      this.bridgePhase === 'failed' &&
      (this.bridgeFailureReason === 'not_installed' ||
        this.bridgeFailureReason === 'signature_invalid' ||
        this.bridgeFailureReason === 'verification_failed' ||
        this.bridgeFailureReason === 'version_mismatch')
    if (inspected.kind === 'ok') {
      this.verifiedProtocolBridge = inspected.component
      this.bridgeDiskReason = undefined
      if (this.bridgePhase !== 'installing') {
        this.bridgePhase = 'ready'
        this.bridgeFailureReason = undefined
      }
    } else if (inspected.kind === 'missing') {
      this.verifiedProtocolBridge = null
      this.bridgeDiskReason = undefined
      if (
        this.bridgePhase === 'ready' ||
        (isDiskFailure && this.bridgeFailureReason !== 'not_installed')
      ) {
        this.bridgePhase = 'idle'
        this.bridgeFailureReason = undefined
      }
    } else {
      this.verifiedProtocolBridge = null
      this.bridgeDiskReason = inspected.reason
      if (this.bridgePhase === 'ready') {
        this.bridgePhase = 'idle'
      } else if (isDiskFailure) {
        this.bridgeFailureReason = inspected.reason
      }
    }
  }

  private buildBridgeBody(): ProviderBridgeSnapshotBody {
    const installed = this.bridgeSupported && this.verifiedProtocolBridge !== null
    let state: WireProviderBridgeState
    if (this.bridgePhase === 'installing') {
      state = 'installing'
    } else if (installed) {
      state = 'ready'
    } else if (this.bridgePhase === 'failed') {
      state = 'failed'
    } else {
      state = 'idle'
    }

    const reason: WireSharingReason | undefined =
      state === 'failed'
        ? (this.bridgeFailureReason ?? 'install_failed')
        : state === 'idle'
          ? !this.bridgeSupported
            ? 'unsupported'
            : this.bridgeDiskReason
          : undefined

    const progress =
      state === 'installing' && typeof this.bridgeInstallProgress === 'number'
        ? Math.max(0, Math.min(1, Math.round(this.bridgeInstallProgress * 100) / 100))
        : undefined

    return {
      supported: this.bridgeSupported,
      installed,
      version: this.protocolBridgeVersion,
      state,
      ...(progress !== undefined ? { progress } : {}),
      ...(reason !== undefined ? { reason } : {}),
    }
  }

  private commitBridgeSnapshot(alwaysIncrement: boolean): WireProviderBridgeSnapshot | null {
    const body = this.buildBridgeBody()
    if (!alwaysIncrement && this.lastBridgeBody && isDeepStrictEqual(this.lastBridgeBody, body)) {
      return null
    }
    this.lastBridgeBody = body
    return {
      revision: ++this.bridgeRevision,
      ...body,
    }
  }

  private emitBridgeIfChanged(): void {
    if (this.closed) return
    const snapshot = this.commitBridgeSnapshot(false)
    if (!snapshot) return
    for (const listener of [...this.bridgeSubscribers]) {
      try {
        listener(snapshot)
      } catch {
        // Isolate subscriber errors from runtime state transitions.
      }
    }
  }

  private buildBody(): SnapshotBody {
    const listening = !this.closed && this.attachedRouter !== null
    const installed = this.supported && this.verifiedRemoteDesktop !== null
    const active =
      this.supported &&
      listening &&
      installed &&
      this.sharingEnabled &&
      this.unregisterDataLane !== null

    let permissionsReady = false
    if (installed) {
      if (this.platform === 'win32') {
        permissionsReady = true
      } else if (this.remoteDesktop) {
        permissionsReady = this.remoteDesktop.getStatus().permissionsReady
      }
    }

    let viewerCount = 0
    let controller: string | undefined
    let mode: RemoteDesktopMode | undefined
    if (active && this.remoteDesktop) {
      const status = this.remoteDesktop.getStatus()
      viewerCount = Math.max(0, Math.floor(status.viewerCount))
      if (viewerCount > 0) {
        const indicator: RemoteDesktopIndicatorState | null = this.remoteDesktop.getIndicatorState()
        const rawName = indicator?.deviceName ?? status.activeController?.deviceName
        controller = sanitizeLabel(rawName, MAX_CONTROLLER_CHARS)
        mode = indicator?.mode ?? (status.activeController ? 'control' : 'view')
      }
    }

    let state: WireSharingState
    if (this.phase === 'installing') {
      state = 'installing'
    } else if (this.phase === 'starting') {
      state = 'starting'
    } else if (active) {
      state = viewerCount > 0 ? 'sharing' : 'ready'
    } else if (this.phase === 'failed') {
      state = 'failed'
    } else {
      state = 'off'
    }

    const reason: WireSharingReason | undefined =
      state === 'failed'
        ? (this.failureReason ?? 'install_failed')
        : state === 'off'
          ? !this.supported
            ? 'unsupported'
            : this.diskReason
          : undefined

    const progress =
      state === 'installing' && typeof this.installProgress === 'number'
        ? Math.max(0, Math.min(100, Math.round(this.installProgress)))
        : undefined

    return {
      supported: this.supported,
      listening,
      installed,
      enabled: active,
      permissionsReady,
      viewerCount,
      ...(controller !== undefined ? { controller } : {}),
      ...(mode !== undefined ? { mode } : {}),
      state,
      ...(progress !== undefined ? { progress } : {}),
      ...(reason !== undefined ? { reason } : {}),
    }
  }

  private commitSnapshot(alwaysIncrement: boolean): WireSharingSnapshot | null {
    const body = this.buildBody()
    if (!alwaysIncrement && this.lastBody && isDeepStrictEqual(this.lastBody, body)) {
      return null
    }
    this.lastBody = body
    return {
      revision: ++this.revision,
      ...body,
    }
  }

  private emitIfChanged(): void {
    if (this.closed || this.suppressEmit) return
    const snapshot = this.commitSnapshot(false)
    if (!snapshot) return
    for (const listener of [...this.subscribers]) {
      try {
        listener(snapshot)
      } catch {
        // Isolate subscriber errors from runtime state transitions.
      }
    }
  }

  private revokeDataLaneSync(): void {
    const unregister = this.unregisterDataLane
    this.unregisterDataLane = null
    if (!unregister) return
    try {
      unregister()
    } catch {
      this.logWriter('warn', 'sharing', 'sharing_stop_failed')
    }
  }

  private enqueueTeardown(
    reason: 'host_disconnected' | 'disabled' | 'plugin_stopped',
  ): Promise<void> {
    const run = async (): Promise<void> => {
      const rd = this.remoteDesktop
      if (!rd) return
      try {
        await rd.disconnectAll(reason)
      } catch {
        this.logWriter('warn', 'sharing', 'sharing_stop_failed')
      }
      try {
        await this.remoteDesktopDriver?.stop()
      } catch {
        this.logWriter('warn', 'sharing', 'sharing_stop_failed')
      }
    }
    const next = this.teardownQueue.then(run, run)
    this.teardownQueue = next.then(
      () => undefined,
      () => undefined,
    )
    return next
  }

  private handleRemoteDesktopRuntimeUpdate(): void {
    if (this.closed) return
    if (this.sharingEnabled && this.remoteDesktop) {
      const status = this.remoteDesktop.getStatus()
      if (this.platform === 'darwin' && !status.permissionsReady) {
        this.operationGen++
        this.revokeDataLaneSync()
        this.sharingEnabled = false
        this.phase = 'failed'
        this.failureReason = 'permissions_required'
        this.logWriter('warn', 'sharing', 'sharing_permissions_missing')
        void this.enqueueTeardown('disabled')
      }
    }
    this.emitIfChanged()
  }

  private handleHelperRunState(runState: NativePluginRunState): void {
    if (this.closed) return
    if (!this.sharingEnabled) return
    if (runState.state === 'failed' || runState.state === 'off') {
      this.operationGen++
      this.revokeDataLaneSync()
      this.sharingEnabled = false
      this.phase = 'failed'
      this.failureReason = mapRunStateFailureToReason(runState) ?? 'install_failed'
      this.logWriter('warn', 'sharing', 'sharing_helper_crashed')
      void this.enqueueTeardown('plugin_stopped')
      this.emitIfChanged()
    }
  }

  /** Subscribes to pushed sharing snapshots (`token = 0`). */
  subscribe(listener: (snapshot: WireSharingSnapshot) => void): () => void {
    this.subscribers.add(listener)
    return () => {
      this.subscribers.delete(listener)
    }
  }

  /** Subscribes to pushed provider-bridge snapshots (`token = 0`). */
  subscribeProviderBridge(listener: (snapshot: WireProviderBridgeSnapshot) => void): () => void {
    this.bridgeSubscribers.add(listener)
    return () => {
      this.bridgeSubscribers.delete(listener)
    }
  }

  /**
   * Intercepts only `host:protocol-bridge`. Reuses an already-installed protocol converter only
   * when backed by a valid Ed25519-signed official manifest matching the pinned version, filename,
   * protocol, size, and SHA-256; otherwise replies immediately with an explicit error (never
   * auto-downloads without prior explicit user authorization).
   */
  handleEvent(host: ProtocolBridgeCallHost, message: HostToMain): boolean {
    if (message.type !== 'host:protocol-bridge') return false
    const { callId } = message
    if (typeof callId !== 'number' || !Number.isSafeInteger(callId)) return true

    let settled = false
    const pending: PendingBridgeCall = {
      settle: (answer) => {
        if (settled) return
        settled = true
        this.pendingBridgeCalls.delete(pending)
        try {
          host.protocolBridgeResult(callId, answer)
        } catch {
          // Ignore host reply errors during teardown.
        }
      },
    }

    if (this.closed) {
      pending.settle({
        path: null,
        error: {
          code: 'not_found',
          message: 'The protocol converter is unavailable while shutting down.',
        },
      })
      return true
    }

    this.pendingBridgeCalls.add(pending)
    void this.resolveProtocolBridge().then(
      (answer) => pending.settle(answer),
      () =>
        pending.settle({
          path: null,
          error: {
            code: 'unknown',
            message: 'Could not verify the protocol converter installation.',
          },
        }),
    )
    return true
  }

  private async resolveProtocolBridge(): Promise<{
    path: string | null
    error: { code: ProtocolBridgeFailureCode; message: string } | null
  }> {
    const entry = createProtocolBridgeManifestEntry(this.appVersion, this.platform, this.arch)
    if (!isNativePluginCompatible(entry, this.platform, this.arch)) {
      return {
        path: null,
        error: {
          code: 'invalid',
          message: 'The protocol converter does not run on this system.',
        },
      }
    }

    const inspected = await this.inspectInstalledComponent(PROTOCOL_BRIDGE_PLUGIN_ID)
    if (this.closed) {
      return {
        path: null,
        error: {
          code: 'not_found',
          message: 'The protocol converter is unavailable while shutting down.',
        },
      }
    }

    if (inspected.kind === 'ok') {
      return { path: inspected.component.binaryPath, error: null }
    }
    if (inspected.kind === 'corrupt') {
      if (inspected.reason === 'signature_invalid') {
        this.logWriter('warn', 'sharing', 'protocol_bridge_untrusted')
        return {
          path: null,
          error: {
            code: 'untrusted',
            message: 'Installed protocol converter lacks a valid official signed manifest.',
          },
        }
      }
      if (inspected.reason === 'version_mismatch') {
        this.logWriter('warn', 'sharing', 'protocol_bridge_version_mismatch')
        return {
          path: null,
          error: {
            code: 'not_found',
            message:
              'Installed protocol converter version does not match this Kettu build. Automatic download is disabled.',
          },
        }
      }
      this.logWriter('warn', 'sharing', 'protocol_bridge_integrity_failed')
      return {
        path: null,
        error: {
          code: 'integrity',
          message: 'Installed protocol converter failed integrity verification.',
        },
      }
    }

    this.logWriter('info', 'sharing', 'protocol_bridge_not_installed')
    return {
      path: null,
      error: {
        code: 'not_found',
        message:
          'The official protocol converter is not installed. Automatic download is disabled.',
      },
    }
  }

  /**
   * Attaches an actively listening `RemoteServer['dataLaneRouter']`. Does not register
   * remote desktop data lanes until the user explicitly confirms `start`.
   * Returns a synchronous, idempotent unbind callback that immediately blocks new connections,
   * drops listening state, disables sharing, and tears down active sessions in the background.
   */
  attach(router: RemoteServer['dataLaneRouter']): () => void {
    if (this.closed) {
      return () => {}
    }

    // Switching routers synchronously cuts off any active sharing on the previous router.
    if (this.attachedRouter !== null) {
      this.detachCurrentRouterSync(false)
    }

    const token = ++this.attachmentToken
    this.attachedRouter = router
    if (this.phase === 'failed' && this.failureReason === 'not_listening') {
      this.phase = 'off'
      this.failureReason = undefined
    }
    this.emitIfChanged()

    let unbound = false
    return () => {
      if (unbound) return
      unbound = true
      if (this.attachmentToken !== token) return
      this.detachCurrentRouterSync(true)
    }
  }

  private detachCurrentRouterSync(emit: boolean): void {
    this.attachedRouter = null
    const wasActive =
      this.sharingEnabled || this.unregisterDataLane !== null || this.phase === 'starting'
    this.revokeDataLaneSync()
    if (wasActive) {
      this.operationGen++
      this.sharingEnabled = false
      if (this.phase === 'starting' || this.phase === 'ready' || this.phase === 'sharing') {
        this.phase = 'off'
        this.failureReason = undefined
      }
      void this.enqueueTeardown('host_disconnected')
    }
    if (emit) this.emitIfChanged()
  }

  /** Read-only status inspection: strictly zero network requests and zero helper startup. */
  async status(): Promise<WireSharingSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.phase !== 'installing' && this.phase !== 'starting' && !this.sharingEnabled) {
      await this.refreshInstalledStateFromDisk()
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    return this.commitSnapshot(true)!
  }

  private isSharingInstallBusy(): boolean {
    return (
      this.activeInstallKind !== null ||
      this.installInFlight !== null ||
      this.bridgeInstallInFlight !== null ||
      this.startInFlight !== null ||
      this.phase === 'installing' ||
      this.phase === 'starting'
    )
  }

  private isBridgeInstallBusy(): boolean {
    return (
      this.activeInstallKind !== null ||
      this.installInFlight !== null ||
      this.bridgeInstallInFlight !== null ||
      this.bridgePhase === 'installing'
    )
  }

  /**
   * Explicitly installs the official signed Remote Desktop component after user confirmation.
   * Serialized, interruptible by `stop()`, caches the raw Ed25519-signed manifest for future
   * offline re-verification, enforces non-silent post-install disable on disk, and leaves
   * sharing disabled (`off`) after completion.
   */
  async install(revision: number): Promise<WireSharingSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.revision === 0 || revision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (this.isSharingInstallBusy()) {
      throw new PreviewError('session_busy')
    }
    if (this.sharingEnabled) {
      throw new PreviewError('conflict')
    }

    if (!this.supported) {
      this.phase = 'failed'
      this.failureReason = 'unsupported'
      return this.commitSnapshot(true)!
    }

    await this.refreshInstalledStateFromDisk()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.isSharingInstallBusy()) {
      throw new PreviewError('session_busy')
    }
    if (this.sharingEnabled || revision !== this.revision || this.verifiedRemoteDesktop !== null) {
      throw new PreviewError('conflict')
    }

    const gen = ++this.operationGen
    const aborted = (): boolean => this.closed || gen !== this.operationGen
    const controller = new AbortController()
    this.activeInstallKind = 'remote-desktop'
    this.installAbort = controller
    this.phase = 'installing'
    this.installProgress = 0
    this.failureReason = undefined
    this.diskReason = undefined
    this.emitIfChanged()

    const run = (async (): Promise<void> => {
      const host = await this.ensurePluginHostReady()
      if (aborted()) return

      const selected = await this.fetchVerifiedRemoteDesktopEntry(host, controller.signal)
      if (aborted()) return
      if (!selected.ok) {
        this.phase = 'failed'
        this.installProgress = undefined
        this.failureReason = selected.reason
        this.logWriter(
          'warn',
          'sharing',
          selected.reason === 'version_mismatch'
            ? 'sharing_version_mismatch'
            : 'sharing_install_failed',
        )
        return
      }

      const onProgress = (progress: NativePluginInstallProgress): void => {
        if (aborted() || this.phase !== 'installing') return
        const pct = Math.max(0, Math.min(100, Math.round(progress.percent)))
        if (this.installProgress !== pct) {
          this.installProgress = pct
          this.emitIfChanged()
        }
      }

      this.suppressEmit = true
      try {
        await host.install(REMOTE_DESKTOP_PLUGIN_ID, (progress) => {
          this.suppressEmit = false
          onProgress(progress)
          this.suppressEmit = true
        })
      } finally {
        this.suppressEmit = false
      }

      // Never leave enabled=true persisted in registry.json; surface disable failure explicitly.
      const disableFn =
        this.options.disableAfterInstall ??
        ((h: ClientNativePluginHost) =>
          h.setEnabled(REMOTE_DESKTOP_PLUGIN_ID, false).then(() => {}))
      try {
        await disableFn(host)
        const persistedDisabled = await this.verifyRegistryDisabledOnDisk(REMOTE_DESKTOP_PLUGIN_ID)
        if (!persistedDisabled) {
          throw new NativePluginError('io', 'Failed to persist disabled state after install')
        }
      } catch {
        this.logWriter('error', 'sharing', 'sharing_disable_failed')
        await this.enqueueTeardown('disabled')
        if (aborted()) return
        this.verifiedRemoteDesktop = null
        this.phase = 'failed'
        this.installProgress = undefined
        this.failureReason = 'install_failed'
        return
      }

      if (aborted()) return

      try {
        await this.writeCachedSignedManifest(REMOTE_DESKTOP_PLUGIN_ID, selected.rawManifest)
      } catch {
        this.logWriter('error', 'sharing', 'sharing_install_failed')
        if (aborted()) return
        this.verifiedRemoteDesktop = null
        this.phase = 'failed'
        this.installProgress = undefined
        this.failureReason = 'install_failed'
        return
      }

      if (aborted()) return

      await this.refreshInstalledStateFromDisk()
      if (aborted()) return

      if (this.verifiedRemoteDesktop === null) {
        this.phase = 'failed'
        this.installProgress = undefined
        this.failureReason = this.diskReason ?? 'verification_failed'
        this.logWriter('warn', 'sharing', 'sharing_install_failed')
        return
      }

      this.phase = 'off'
      this.installProgress = undefined
      this.failureReason = undefined
    })()

    this.installInFlight = run
    try {
      await run
    } catch (error) {
      if (aborted() || isAbortError(error) || controller.signal.aborted) {
        this.logWriter('info', 'sharing', 'sharing_install_aborted')
        if (this.closed) throw new PreviewError('operation_restricted')
        return {
          revision: this.revision,
          ...this.buildBody(),
        }
      }
      this.phase = 'failed'
      this.installProgress = undefined
      this.failureReason = mapInstallErrorToReason(error)
      this.logWriter('warn', 'sharing', 'sharing_install_failed')
    } finally {
      if (this.activeInstallKind === 'remote-desktop') this.activeInstallKind = null
      if (this.installInFlight === run) this.installInFlight = null
      if (this.installAbort === controller) this.installAbort = null
    }

    if (this.closed) throw new PreviewError('operation_restricted')
    if (aborted()) {
      return {
        revision: this.revision,
        ...this.buildBody(),
      }
    }
    return this.commitSnapshot(true)!
  }

  private async fetchVerifiedRemoteDesktopEntry(
    host: ClientNativePluginHost,
    signal: AbortSignal,
  ): Promise<
    | { ok: true; entry: NativePluginManifestEntry; rawManifest: CachedSignedManifest }
    | { ok: false; reason: WireSharingReason }
  > {
    const fetcher = this.createAbortableFetcher()
    const route = this.downloadRoute()
    const hostProtocol = this.hostProtocolVersionFn(REMOTE_DESKTOP_PLUGIN_ID)

    let channelNetworkError: NativePluginError | null = null
    try {
      const { manifest } = await fetchSignedChannelManifest({
        pluginId: REMOTE_DESKTOP_PLUGIN_ID,
        appVersion: this.appVersion,
        route,
        keys: this.options.keys,
        platform: this.platform,
        arch: this.arch,
        fetcher,
        signal,
      })
      const compatible = selectCompatibleChannelRelease(manifest, {
        platform: this.platform,
        arch: this.arch,
        headlessOnly: false,
        hostProtocolVersion: hostProtocol,
        appVersion: this.appVersion,
      })
      if (!compatible) {
        return { ok: false, reason: 'version_mismatch' }
      }
      if (!compatible.official || compatible.sha256.toLowerCase() === PLACEHOLDER_SHA256) {
        return { ok: false, reason: 'signature_invalid' }
      }
      const applied = host.applySignedChannelManifest(manifest)
      if (!applied) {
        return { ok: false, reason: 'version_mismatch' }
      }
      return { ok: true, entry: applied, rawManifest: manifest }
    } catch (error) {
      if (signal.aborted || isAbortError(error)) throw error
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        return { ok: false, reason: 'signature_invalid' }
      }
      if (error instanceof NativePluginError && error.code === 'network') {
        channelNetworkError = error
      }
    }

    // Fallback to the release-scoped signed manifest when the independent channel is unavailable.
    try {
      const { manifest } = await fetchSignedReleaseManifest({
        kettuVersion: this.appVersion,
        route,
        keys: this.options.keys,
        platform: this.platform,
        arch: this.arch,
        fetcher,
        signal,
      })
      const matching = manifest.plugins.find(
        (entry) =>
          entry.id === REMOTE_DESKTOP_PLUGIN_ID &&
          isNativePluginCompatible(entry, this.platform, this.arch, { headlessOnly: false }),
      )
      if (!matching) {
        return { ok: false, reason: 'version_mismatch' }
      }
      if (!matching.official || matching.sha256.toLowerCase() === PLACEHOLDER_SHA256) {
        return { ok: false, reason: 'signature_invalid' }
      }
      if (
        typeof hostProtocol === 'number' &&
        (hostProtocol < matching.minProtocolVersion || hostProtocol > matching.maxProtocolVersion)
      ) {
        return { ok: false, reason: 'version_mismatch' }
      }
      host.registerEntry(matching, { signed: true })
      return { ok: true, entry: matching, rawManifest: manifest }
    } catch (error) {
      if (signal.aborted || isAbortError(error)) throw error
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        return { ok: false, reason: 'signature_invalid' }
      }
      if (error instanceof NativePluginError && error.code === 'invalid') {
        return { ok: false, reason: 'version_mismatch' }
      }
      if (channelNetworkError || (error instanceof NativePluginError && error.code === 'network')) {
        return { ok: false, reason: 'offline' }
      }
      return { ok: false, reason: mapInstallErrorToReason(error) }
    }
  }

  /** Read-only protocol-bridge inspection: strictly zero network and zero process startup. */
  async providerBridgeStatus(): Promise<WireProviderBridgeSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.bridgePhase !== 'installing') {
      await this.refreshProtocolBridgeStateFromDisk()
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    return this.commitBridgeSnapshot(true)!
  }

  /**
   * Explicitly installs the official signed protocol converter matching the pinned repo version
   * after user confirmation. Mutually exclusive with desktop sharing installation to keep the
   * shared `registry.json` consistent, without blocking `stop()` on desktop sharing.
   */
  async installProviderBridge(revision: number): Promise<WireProviderBridgeSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.bridgeRevision === 0 || revision !== this.bridgeRevision) {
      throw new PreviewError('conflict')
    }
    if (this.isBridgeInstallBusy()) {
      throw new PreviewError('session_busy')
    }

    if (!this.bridgeSupported) {
      this.bridgePhase = 'failed'
      this.bridgeFailureReason = 'unsupported'
      return this.commitBridgeSnapshot(true)!
    }

    await this.refreshProtocolBridgeStateFromDisk()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.isBridgeInstallBusy()) {
      throw new PreviewError('session_busy')
    }
    if (revision !== this.bridgeRevision || this.verifiedProtocolBridge !== null) {
      throw new PreviewError('conflict')
    }

    const gen = ++this.bridgeOperationGen
    const aborted = (): boolean => this.closed || gen !== this.bridgeOperationGen
    const controller = new AbortController()
    this.activeInstallKind = 'protocol-bridge'
    this.bridgeInstallAbort = controller
    this.bridgePhase = 'installing'
    this.bridgeInstallProgress = 0
    this.bridgeFailureReason = undefined
    this.bridgeDiskReason = undefined
    this.emitBridgeIfChanged()

    const run = (async (): Promise<void> => {
      const host = await this.ensurePluginHostReady()
      if (aborted()) return

      const selected = await this.fetchVerifiedProtocolBridgeEntry(host, controller.signal)
      if (aborted()) return
      if (!selected.ok) {
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = selected.reason
        this.logWriter(
          'warn',
          'sharing',
          selected.reason === 'version_mismatch'
            ? 'protocol_bridge_version_mismatch'
            : 'protocol_bridge_install_failed',
        )
        return
      }

      const onProgress = (progress: NativePluginInstallProgress): void => {
        if (aborted() || this.bridgePhase !== 'installing') return
        const normalized = Math.max(0, Math.min(1, Math.round(progress.percent) / 100))
        if (this.bridgeInstallProgress !== normalized) {
          this.bridgeInstallProgress = normalized
          this.emitBridgeIfChanged()
        }
      }

      await host.install(PROTOCOL_BRIDGE_PLUGIN_ID, onProgress)

      // Never persist enabled=true in registry.json; protocol-bridge is invoked on demand only.
      try {
        await host.setEnabled(PROTOCOL_BRIDGE_PLUGIN_ID, false)
        const persistedDisabled = await this.verifyRegistryDisabledOnDisk(PROTOCOL_BRIDGE_PLUGIN_ID)
        if (!persistedDisabled) {
          throw new NativePluginError('io', 'Failed to persist disabled state for protocol bridge')
        }
      } catch {
        this.logWriter('error', 'sharing', 'protocol_bridge_disable_failed')
        if (aborted()) return
        this.verifiedProtocolBridge = null
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = 'install_failed'
        return
      }

      if (aborted()) return

      try {
        await this.writeCachedSignedManifest(PROTOCOL_BRIDGE_PLUGIN_ID, selected.rawManifest)
      } catch {
        this.logWriter('error', 'sharing', 'protocol_bridge_install_failed')
        if (aborted()) return
        this.verifiedProtocolBridge = null
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = 'install_failed'
        return
      }

      if (aborted()) return

      await this.refreshProtocolBridgeStateFromDisk()
      if (aborted()) return

      if (this.verifiedProtocolBridge === null) {
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = this.bridgeDiskReason ?? 'verification_failed'
        this.logWriter('warn', 'sharing', 'protocol_bridge_install_failed')
        return
      }

      this.bridgePhase = 'ready'
      this.bridgeInstallProgress = undefined
      this.bridgeFailureReason = undefined
    })()

    this.bridgeInstallInFlight = run
    try {
      await run
    } catch (error) {
      if (aborted() || isAbortError(error) || controller.signal.aborted) {
        this.logWriter('info', 'sharing', 'protocol_bridge_install_aborted')
        if (this.closed) throw new PreviewError('operation_restricted')
        return {
          revision: this.bridgeRevision,
          ...this.buildBridgeBody(),
        }
      }
      this.bridgePhase = 'failed'
      this.bridgeInstallProgress = undefined
      this.bridgeFailureReason = mapInstallErrorToReason(error)
      this.logWriter('warn', 'sharing', 'protocol_bridge_install_failed')
    } finally {
      if (this.activeInstallKind === 'protocol-bridge') this.activeInstallKind = null
      if (this.bridgeInstallInFlight === run) this.bridgeInstallInFlight = null
      if (this.bridgeInstallAbort === controller) this.bridgeInstallAbort = null
    }

    if (this.closed) throw new PreviewError('operation_restricted')
    if (aborted()) {
      return {
        revision: this.bridgeRevision,
        ...this.buildBridgeBody(),
      }
    }
    return this.commitBridgeSnapshot(true)!
  }

  /** Cancels an in-flight protocol-bridge install without disturbing desktop sharing state. */
  async cancelProviderBridgeInstall(): Promise<WireProviderBridgeSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    this.bridgeOperationGen++

    const abort = this.bridgeInstallAbort
    this.bridgeInstallAbort = null
    abort?.abort()

    this.bridgeInstallProgress = undefined
    this.bridgeFailureReason = undefined
    this.bridgePhase = 'idle'
    await this.refreshProtocolBridgeStateFromDisk()
    if (this.closed) throw new PreviewError('operation_restricted')
    return this.commitBridgeSnapshot(true)!
  }

  private async fetchVerifiedProtocolBridgeEntry(
    host: ClientNativePluginHost,
    signal: AbortSignal,
  ): Promise<
    | { ok: true; entry: NativePluginManifestEntry; rawManifest: SignedReleaseManifest }
    | { ok: false; reason: WireSharingReason }
  > {
    const fetcher = this.createAbortableFetcher()
    const route = this.downloadRoute()
    const expectedBinaryName = protocolBridgeFile(this.platform as Platform)

    try {
      const { manifest } = await fetchSignedReleaseManifest({
        kettuVersion: this.appVersion,
        route,
        keys: this.options.keys,
        platform: this.platform,
        arch: this.arch,
        fetcher,
        signal,
      })
      const matching = manifest.plugins.find(
        (entry) =>
          entry.id === PROTOCOL_BRIDGE_PLUGIN_ID &&
          isNativePluginCompatible(entry, this.platform, this.arch, { headlessOnly: false }),
      )
      if (!matching) {
        return { ok: false, reason: 'version_mismatch' }
      }
      const checked = validateVerifiedEntryCompatibility(
        matching,
        PROTOCOL_BRIDGE_PLUGIN_ID,
        this.protocolBridgeVersion,
        {
          appVersion: this.appVersion,
          expectedBinaryName,
          hostProtocolVersion: PROTOCOL_BRIDGE_PROTOCOL_VERSION,
          pinnedProtocolBridgeVersion: this.protocolBridgeVersion,
        },
      )
      if (!checked.ok) {
        return { ok: false, reason: checked.reason }
      }
      host.registerEntry(checked.entry, { signed: true })
      return { ok: true, entry: checked.entry, rawManifest: manifest }
    } catch (error) {
      if (signal.aborted || isAbortError(error)) throw error
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        return { ok: false, reason: 'signature_invalid' }
      }
      if (error instanceof NativePluginError && error.code === 'invalid') {
        return { ok: false, reason: 'version_mismatch' }
      }
      if (error instanceof NativePluginError && error.code === 'network') {
        return { ok: false, reason: 'offline' }
      }
      return { ok: false, reason: mapInstallErrorToReason(error) }
    }
  }

  /**
   * Starts local desktop sharing only when supported, direct hosting is actively listening,
   * the official signed component is cryptographically verified on disk against its cached
   * signed manifest, and the user explicitly confirmed this session against the current revision.
   */
  async start(revision: number): Promise<WireSharingSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.revision === 0 || revision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (
      this.installInFlight !== null ||
      this.startInFlight !== null ||
      this.phase === 'installing' ||
      this.phase === 'starting'
    ) {
      throw new PreviewError('session_busy')
    }
    if (this.sharingEnabled && this.unregisterDataLane !== null) {
      return this.commitSnapshot(true)!
    }

    if (!this.supported) {
      this.phase = 'failed'
      this.failureReason = 'unsupported'
      return this.commitSnapshot(true)!
    }

    const router = this.attachedRouter
    if (!router) {
      this.phase = 'failed'
      this.failureReason = 'not_listening'
      return this.commitSnapshot(true)!
    }

    await this.refreshInstalledStateFromDisk()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!this.verifiedRemoteDesktop) {
      this.phase = 'failed'
      this.failureReason = this.diskReason ?? 'not_installed'
      return this.commitSnapshot(true)!
    }

    const gen = ++this.operationGen
    const aborted = (): boolean =>
      this.closed || gen !== this.operationGen || this.attachedRouter !== router
    this.phase = 'starting'
    this.failureReason = undefined
    this.emitIfChanged()

    const rdService = this.ensureRemoteDesktopService()
    const installedSnapshot = this.verifiedRemoteDesktop

    const run = (async (): Promise<void> => {
      try {
        await rdService.handleRequest(LOCAL_CALLER, 'remoteDesktop.probePermissions', {})
      } catch (error) {
        await this.enqueueTeardown('plugin_stopped')
        if (aborted()) return
        const reason = mapStartErrorToReason(error, this.remoteDesktopDriver?.getRunState())
        if (reason === 'version_mismatch' || reason === 'signature_invalid') {
          this.verifiedRemoteDesktop = null
          this.diskReason = reason
          this.logWriter(
            'warn',
            'sharing',
            reason === 'version_mismatch' ? 'sharing_version_mismatch' : 'sharing_manifest_invalid',
          )
        } else {
          this.logWriter('warn', 'sharing', 'sharing_start_failed')
        }
        this.phase = 'failed'
        this.failureReason = reason
        return
      }

      if (aborted()) {
        await this.enqueueTeardown('host_disconnected')
        return
      }

      const liveStatus = rdService.getStatus()
      // Verify the helper's reported version if available against the verified installed version.
      const bridgeVersion = this.options.bridge?.state.version ?? null
      if (bridgeVersion && bridgeVersion !== installedSnapshot.version) {
        await this.enqueueTeardown('plugin_stopped')
        if (aborted()) return
        this.verifiedRemoteDesktop = null
        this.diskReason = 'version_mismatch'
        this.phase = 'failed'
        this.failureReason = 'version_mismatch'
        this.logWriter('warn', 'sharing', 'sharing_version_mismatch')
        return
      }

      if (!liveStatus.permissionsReady) {
        await this.enqueueTeardown('disabled')
        if (aborted()) return
        this.phase = 'failed'
        this.failureReason = 'permissions_required'
        this.logWriter('warn', 'sharing', 'sharing_permissions_missing')
        return
      }

      // Final synchronous re-check right before enabling Data Lane registration.
      if (aborted()) {
        await this.enqueueTeardown('host_disconnected')
        return
      }

      this.sharingEnabled = true
      this.unregisterDataLane = rdService.registerDataLane(router)
      this.phase = 'ready'
      this.failureReason = undefined
    })()

    this.startInFlight = run
    try {
      await run
    } finally {
      if (this.startInFlight === run) this.startInFlight = null
    }

    if (this.closed) throw new PreviewError('operation_restricted')
    if (gen !== this.operationGen) {
      return {
        revision: this.revision,
        ...this.buildBody(),
      }
    }
    return this.commitSnapshot(true)!
  }

  /**
   * Immediately stops desktop sharing, revokes Data Lane registration, aborts any in-flight
   * install/start, disconnects all viewers/controllers, and stops the helper. Never requires
   * confirmation and never throws on helper teardown errors.
   */
  async stop(): Promise<WireSharingSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    this.operationGen++

    const abort = this.installAbort
    this.installAbort = null
    abort?.abort()

    this.revokeDataLaneSync()
    this.sharingEnabled = false
    this.phase = 'off'
    this.installProgress = undefined
    this.failureReason = undefined

    await this.enqueueTeardown('host_disconnected')
    if (this.closed) throw new PreviewError('operation_restricted')
    return this.commitSnapshot(true)!
  }

  /** Idempotently shuts down sharing, cancels installs, settles bridge calls, and disposes hosts. */
  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.operationGen++
    this.bridgeOperationGen++
    this.subscribers.clear()
    this.bridgeSubscribers.clear()

    const abort = this.installAbort
    this.installAbort = null
    abort?.abort()

    const bridgeAbort = this.bridgeInstallAbort
    this.bridgeInstallAbort = null
    bridgeAbort?.abort()

    this.attachedRouter = null
    this.attachmentToken++
    this.revokeDataLaneSync()
    this.sharingEnabled = false
    this.phase = 'off'
    this.installProgress = undefined
    this.failureReason = undefined
    this.bridgePhase = 'idle'
    this.bridgeInstallProgress = undefined
    this.bridgeFailureReason = undefined

    for (const pending of [...this.pendingBridgeCalls]) {
      pending.settle({
        path: null,
        error: {
          code: 'not_found',
          message: 'The protocol converter is unavailable while shutting down.',
        },
      })
    }
    this.pendingBridgeCalls.clear()

    this.unsubRunState?.()
    this.unsubRunState = null

    await Promise.allSettled([
      this.installInFlight ?? Promise.resolve(),
      this.bridgeInstallInFlight ?? Promise.resolve(),
      this.startInFlight ?? Promise.resolve(),
      this.teardownQueue,
    ])

    const rd = this.remoteDesktop
    this.remoteDesktop = null
    this.remoteDesktopDriver = null
    if (rd) {
      await rd.dispose().catch(() => {})
    }

    const plugins = this.pluginHost
    this.pluginHost = null
    this.pluginHostReady = null
    if (plugins) {
      await plugins.dispose().catch(() => {})
    }
  }
}

export class SharingService {
  private closed = false
  private closingPromise: Promise<void> | null = null
  private readonly unsubscribe: () => void

  constructor(
    private readonly ctx: ServiceContext,
    private readonly native: LiveNative,
  ) {
    this.unsubscribe = this.native.subscribe((snapshot) => {
      if (!this.closed) {
        this.ctx.emit(0, snapshot)
      }
    })
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseSharingRequest(data)
    try {
      switch (request.action) {
        case 'status':
          return await this.native.status()
        case 'install':
          return await this.native.install(request.revision)
        case 'start':
          return await this.native.start(request.revision)
        case 'stop':
          return await this.native.stop()
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.unsubscribe()
    try {
      await this.native.stop()
    } catch {
      // LiveNative may already be closed during outer shutdown.
    }
  }
}

export class ProviderBridgeService {
  private closed = false
  private closingPromise: Promise<void> | null = null
  private readonly unsubscribe: () => void

  constructor(
    private readonly ctx: ServiceContext,
    private readonly native: LiveNative,
  ) {
    this.unsubscribe = this.native.subscribeProviderBridge((snapshot) => {
      if (!this.closed) {
        this.ctx.emit(0, snapshot)
      }
    })
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseProviderBridgeRequest(data)
    try {
      switch (request.action) {
        case 'status':
          return await this.native.providerBridgeStatus()
        case 'install':
          return await this.native.installProviderBridge(request.revision)
        case 'cancel':
          return await this.native.cancelProviderBridgeInstall()
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.unsubscribe()
    try {
      await this.native.cancelProviderBridgeInstall()
    } catch {
      // LiveNative may already be closed during outer shutdown.
    }
  }
}
