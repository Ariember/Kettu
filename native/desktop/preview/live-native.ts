// Protocol-bridge and native-plugin callback coordinator for GPUI `--live` mode.
// Reuses ClientNativePluginHost, protocol-bridge, and manifest verification primitives with
// strict official Ed25519 signature re-verification on every read/callback, zero constructor I/O,
// no dev/env binary overrides, and no auto-download/auto-enable.
import { lstat, readFile } from 'node:fs/promises'
import { hostname } from 'node:os'
import { isAbsolute, join } from 'node:path'
import process from 'node:process'
import { isDeepStrictEqual } from 'node:util'
import type { HostEvent } from '@shared/agent-host'
import { ATTENTION_SETTING } from '@shared/attention'
import type { HostActivitySnapshot, HostToMain } from '@shared/host-control'
import type { IslandState } from '@shared/island'
import type { Locale } from '@shared/locale'
import { writeLog, type LogLevel } from '@shared/log/process-log'
import {
  DYNAMIC_ISLAND_PLUGIN_ID,
  isNativePluginCompatible,
  isNativePluginId,
  isSafeNativeBinaryName,
  PROTOCOL_BRIDGE_PLUGIN_ID,
  type NativePluginId,
  type NativePluginInstallProgress,
  type NativePluginManifestEntry,
  type NativePluginRecord,
  type NativePluginsSnapshot,
  type SignedNativePluginChannelManifest,
  type SignedReleaseManifest,
} from '@shared/native-plugins'
import type { PluginRecallList } from '@shared/plugin-recalls'
import type { Platform } from '@shared/platform'
import { protocolBridgeFile, type ProtocolBridgeFailureCode } from '@shared/protocol-bridge'
import { normalizeDeviceName } from '@shared/remote/device'
import type { UpdateStatus } from '@shared/updates'
import { version as PACKAGE_VERSION } from '../../../package.json'
import type { AgentHost } from '../../../src/agent-host/host'
import { isInside } from '../../../src/agent-host/paths'
import {
  islandHelperStrings,
  setLocale as setHostI18nLocale,
} from '../../../src/host-services/i18n'
import {
  IslandBridge,
  type HelperProcess,
  type IslandConnection,
  type IslandLog,
  type IslandTarget,
} from '../../../src/host-services/island/bridge'
import { spawnIslandHelper } from '../../../src/host-services/island/helper'
import { ISLAND_HOST_EVENTS } from '../../../src/host-services/island/host-feed'
import { InProcessIslandPort } from '../../../src/host-services/island/host-port'
import type { NoticeAction } from '../../../src/host-services/island/notices'
import type { ColorMode } from '../../../src/host-services/island/protocol'
import {
  islandSnapshotPath,
  IslandSnapshotWriter,
} from '../../../src/host-services/island/snapshot'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import {
  ClientNativePluginHost,
  createDynamicIslandManifestEntry,
  DEFAULT_DYNAMIC_ISLAND_VERSION,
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
  protocolBridgeFailure,
  registerProtocolBridge,
} from '../../../src/host-services/native-plugins/protocol-bridge'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

const NATIVE_PLUGINS_DIR = 'native-plugins'
const REGISTRY_FILE = 'registry.json'
// Leading dot keeps the cached raw signed manifest preserved by pruneOldVersions() while
// staying inside `<baseDir>/<pluginId>` so uninstall cleans it automatically.
const SIGNED_MANIFEST_CACHE_FILE = '.signed-manifest.json'
const PROTOCOL_BRIDGE_PROTOCOL_VERSION = 1
const PLACEHOLDER_SHA256 = '0'.repeat(64)
const SHA256_HEX_RE = /^[0-9a-f]{64}$/

const SILENT_PLUGIN_LOGGER: NativePluginLogger = {
  info: () => {},
  warn: () => {},
  error: () => {},
}

const SILENT_ISLAND_LOGGER: IslandLog = {
  debug: () => {},
  info: () => {},
  warn: () => {},
  error: () => {},
}

export type IslandLocalHost = Pick<AgentHost, 'connect' | 'setLiveActivityEnabled'>

export type ProtocolBridgeCallHost = Pick<
  AgentHost,
  'protocolBridgeResult' | 'protocolBridgeProgress'
>

import type {
  WireProviderBridgeState,
  WireProviderBridgeReason,
  WireProviderBridgeSnapshot,
} from './live-provider-bridge'
export type { WireProviderBridgeState, WireProviderBridgeSnapshot }

export type NativeLogCode =
  | 'sharing_profile_invalid'
  | 'sharing_registry_corrupt'
  | 'sharing_manifest_invalid'
  | 'sharing_version_mismatch'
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
  drivers?: readonly NativePluginDriver[]
  recalls?: () => Promise<PluginRecallList | null>
  now?: () => number
  hostName?: () => string
  writeLog?: NativeLogWriter
  protocolBridgeVersion?: string
  hostProtocolVersion?: (id: NativePluginId) => number | null
  /** Test-only or platform override for spawning the macOS Dynamic Island helper. */
  islandSpawn?: (resolveBinary: () => string | null) => Promise<HelperProcess | null>
  /** Optional custom or disabled (`null`) Dynamic Island JSON snapshot writer. */
  islandSnapshot?: IslandSnapshotWriter | null
  /** Test-only override for connecting IslandBridge to the local AgentHost. */
  islandConnectLocal?: (
    onEvent: (event: HostEvent) => void,
    onClose: () => void,
  ) => IslandConnection | null
  /** Color mode reader for Dynamic Island appearance updates. */
  islandColorMode?: () => ColorMode
  /** Window focus reader controlling whether Dynamic Island suppresses active-window pops. */
  islandWindowFocused?: () => boolean
  /** Callback when the Dynamic Island helper asks Kettu to focus a session, task, or new session. */
  onIslandOpen?: (target: IslandTarget | null) => void
  /** Callback when a Dynamic Island notice action is clicked. */
  onIslandNoticeAction?: (action: NoticeAction) => void
  /** Callback when the Dynamic Island runtime state changes. */
  onIslandStateChange?: (state: IslandState) => void
  /** Callback for `host:live-activity` snapshots produced by AgentHost. */
  onLiveActivity?: (activity: HostActivitySnapshot) => void
  /** Optional Kettu update status provider for Dynamic Island update notices. */
  updateStatus?: () => UpdateStatus | null
  /** Optional logger for IslandBridge diagnostics. */
  islandLog?: IslandLog
}

type ProviderBridgeSnapshotBody = Omit<WireProviderBridgeSnapshot, 'revision'>

type ActiveInstallKind = 'protocol-bridge' | 'native-plugin'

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

interface BridgeResolveResult {
  path: string | null
  error: { code: ProtocolBridgeFailureCode; message: string } | null
}

interface PendingBridgeCall {
  settle(answer: BridgeResolveResult): void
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

function mapInstallErrorToReason(error: unknown): WireProviderBridgeReason {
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

function validateVerifiedEntryCompatibility(
  entry: NativePluginManifestEntry,
  pluginId: typeof PROTOCOL_BRIDGE_PLUGIN_ID,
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
  if (entry.version !== options.pinnedProtocolBridgeVersion) {
    return { ok: false, reason: 'version_mismatch' }
  }
  if (
    PROTOCOL_BRIDGE_PROTOCOL_VERSION < entry.minProtocolVersion ||
    PROTOCOL_BRIDGE_PROTOCOL_VERSION > entry.maxProtocolVersion
  ) {
    return { ok: false, reason: 'version_mismatch' }
  }
  return { ok: true, entry }
}

function matchCachedSignedManifest(
  raw: unknown,
  pluginId: typeof PROTOCOL_BRIDGE_PLUGIN_ID,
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
  // from an earlier Kettu version when the pinned bridge version did not change.
  if (Object.hasOwn(raw, 'kettuVersion') || Object.hasOwn(raw, 'plugins')) {
    const verified = verifyReleaseManifest(raw, {
      keys: options.keys,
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
  private readonly bridgeSupported: boolean
  private readonly protocolBridgeVersion: string
  private readonly now: () => number
  private readonly logWriter: NativeLogWriter
  private readonly hostProtocolVersionFn: (id: NativePluginId) => number | null

  private closed = false
  private closingPromise: Promise<void> | null = null

  private pluginHost: ClientNativePluginHost | null = null
  private pluginHostReady: Promise<void> | null = null

  private activeInstallKind: ActiveInstallKind | null = null

  // Independent state for the official protocol-bridge installer (`providerBridge` service).
  private bridgePhase: WireProviderBridgeState = 'idle'
  private bridgeInstallProgress: number | undefined
  private bridgeFailureReason: WireProviderBridgeReason | undefined
  private verifiedProtocolBridge: VerifiedInstalledComponent | null = null
  private bridgeDiskReason: ComponentFailureReason | undefined
  private bridgeOperationGen = 0
  private bridgeInstallAbort: AbortController | null = null
  private bridgeInstallInFlight: Promise<BridgeResolveResult> | null = null
  private bridgeEnsureInFlight: Promise<BridgeResolveResult> | null = null
  private readonly bridgeProgressListeners = new Set<(percent: number) => void>()
  private bridgeRevision = 0
  private lastBridgeBody: ProviderBridgeSnapshotBody | null = null
  private readonly bridgeSubscribers = new Set<(snapshot: WireProviderBridgeSnapshot) => void>()

  private readonly nativePluginSubscribers = new Set<(snapshot: NativePluginsSnapshot) => void>()
  private unsubNativePlugins: (() => void) | null = null
  private nativePluginInstallAbort: AbortController | null = null
  private nativePluginOpInFlight: Promise<void> | null = null

  // macOS Dynamic Island runtime (lazy; zero I/O in constructor, strictly platform-gated).
  private islandBridge: IslandBridge | null = null
  private islandDriver: NativePluginDriver | null = null
  private islandSnapshotWriter: IslandSnapshotWriter | null = null
  private islandLocalHost: IslandLocalHost | null = null
  private islandWindowShown = false
  private islandSettingOverride: boolean | null = null
  private syncingIslandSetting = false
  private lastLiveActivity: HostActivitySnapshot | null = null
  private readonly liveActivitySubscribers = new Set<(activity: HostActivitySnapshot) => void>()

  private readonly pendingBridgeCalls = new Set<PendingBridgeCall>()

  constructor(
    private readonly profile: string,
    private readonly settings: Pick<LiveSettings, 'snapshot'> &
      Partial<Pick<LiveSettings, 'applyExternalPatch' | 'locale'>>,
    private readonly options: LiveNativeOptions = {},
  ) {
    // Pure in-memory initialization: strictly zero filesystem, network, or subprocess I/O.
    this.platform = options.platform ?? process.platform
    this.arch = options.arch ?? process.arch
    this.appVersion = options.appVersion ?? PACKAGE_VERSION
    this.protocolBridgeVersion = options.protocolBridgeVersion ?? PROTOCOL_BRIDGE_VERSION
    this.bridgeSupported = isNativePluginCompatible(
      createProtocolBridgeManifestEntry(this.appVersion, this.platform, this.arch),
      this.platform,
      this.arch,
    )
    this.now = options.now ?? Date.now
    this.logWriter = options.writeLog ?? defaultLogWriter
    this.hostProtocolVersionFn = options.hostProtocolVersion ?? (() => null)
  }

  private nativePluginsDir(): string {
    return join(validateProfileRoot(this.profile), NATIVE_PLUGINS_DIR)
  }

  private signedManifestCachePath(pluginId: typeof PROTOCOL_BRIDGE_PLUGIN_ID): string {
    return join(this.nativePluginsDir(), pluginId, SIGNED_MANIFEST_CACHE_FILE)
  }

  private downloadRoute(): DownloadRouteOptions {
    const snap = this.settings.snapshot()
    return {
      downloadSource: snap.updates.source,
      cloudEnabled: snap.cloud.enabled,
    }
  }

  private resolveHostName(): string {
    const configured = this.settings.snapshot().remote.name?.trim()
    if (configured) return configured
    const raw = (this.options.hostName ?? hostname)()
    return normalizeDeviceName(raw) ?? 'Oinas'
  }

  private resolveLocale(): Locale {
    const fromSettings = this.settings.locale?.()
    if (fromSettings) return fromSettings
    return this.settings.snapshot().general.language === 'zh-CN' ? 'zh-CN' : 'en'
  }

  private resolveIslandColorMode(): ColorMode {
    if (this.options.islandColorMode) return this.options.islandColorMode()
    return this.settings.snapshot().appearance.theme === 'dark' ? 'dark' : 'light'
  }

  private effectiveIslandSettingEnabled(): boolean {
    if (this.islandSettingOverride !== null) return this.islandSettingOverride
    return this.settings.snapshot().notifications.island === true
  }

  private hasCustomDriver(id: NativePluginId): boolean {
    return (this.options.drivers ?? []).some((driver) => driver.id === id)
  }

  private syncIslandNotificationSetting(active: boolean): void {
    this.islandSettingOverride = active
    const applyPatch = this.settings.applyExternalPatch
    if (!applyPatch) return
    if (this.settings.snapshot().notifications.island === active) return
    this.syncingIslandSetting = true
    void applyPatch({ notifications: { island: active } })
      .catch(() => {})
      .finally(() => {
        this.syncingIslandSetting = false
        if (this.islandSettingOverride === active) {
          this.islandSettingOverride = null
        }
      })
  }

  private ensureIslandBridge(enableSnapshot = false): IslandBridge {
    if (this.islandBridge) return this.islandBridge

    if (this.options.islandSnapshot !== undefined) {
      this.islandSnapshotWriter = this.options.islandSnapshot
    } else if (enableSnapshot) {
      this.islandSnapshotWriter = new IslandSnapshotWriter({
        filePath: islandSnapshotPath(validateProfileRoot(this.profile)),
        log: this.options.islandLog ?? SILENT_ISLAND_LOGGER,
      })
    }

    const resolveBinary = (): string | null =>
      this.pluginHost?.getInstalledBinaryPath(DYNAMIC_ISLAND_PLUGIN_ID) ?? null

    const bridge = new IslandBridge({
      enabled: () =>
        this.platform === 'darwin' &&
        !this.closed &&
        Boolean(this.pluginHost?.isEnabled(DYNAMIC_ISLAND_PLUGIN_ID)) &&
        this.effectiveIslandSettingEnabled(),
      allowed: (kind) => {
        const notifications = this.settings.snapshot().notifications
        return kind === 'update'
          ? notifications.updates === true
          : notifications[ATTENTION_SETTING[kind]] === true
      },
      windowFocused: () => this.options.islandWindowFocused?.() ?? false,
      colorMode: () => this.resolveIslandColorMode(),
      reduceMotion: () => this.settings.snapshot().appearance.reduceMotion,
      style: () => this.settings.snapshot().notifications.islandStyle,
      version: this.appVersion,
      locale: () => {
        const loc = this.resolveLocale()
        setHostI18nLocale(loc)
        return loc
      },
      limitView: () => this.settings.snapshot().usage.limits,
      strings: () => {
        setHostI18nLocale(this.resolveLocale())
        return islandHelperStrings()
      },
      spawn: () => {
        if (this.platform !== 'darwin' || this.closed) return Promise.resolve(null)
        if (this.options.islandSpawn) return this.options.islandSpawn(resolveBinary)
        return spawnIslandHelper({
          platform: this.platform,
          resolveBinary,
        })
      },
      connectLocal: (onEvent, onClose) => {
        if (this.options.islandConnectLocal) {
          return this.options.islandConnectLocal(onEvent, onClose)
        }
        const host = this.islandLocalHost
        if (!host) return null
        const channel = new InProcessIslandPort(onEvent, onClose)
        host.connect(channel, null, ISLAND_HOST_EVENTS)
        return channel
      },
      callRemote: () => Promise.reject(new Error('Remote island relay is unavailable')),
      openRemotes: () => [],
      open: (target) => {
        this.options.onIslandOpen?.(target)
      },
      updateStatus: () => this.options.updateStatus?.() ?? null,
      noticeAction: (action) => {
        this.options.onIslandNoticeAction?.(action)
      },
      status: (state) => {
        this.options.onIslandStateChange?.(state)
        this.pluginHost?.notifyDriverStateChanged(DYNAMIC_ISLAND_PLUGIN_ID)
        this.syncLiveActivityDemand()
      },
      log: this.options.islandLog ?? SILENT_ISLAND_LOGGER,
      now: this.now,
      localHostName: () => this.resolveHostName(),
      localPlatform: this.platform,
      snapshot: this.islandSnapshotWriter,
    })

    if (this.islandWindowShown) {
      bridge.firstWindowShown()
      if (this.islandLocalHost || this.options.islandConnectLocal) {
        bridge.localHostReady()
      }
    }

    this.islandBridge = bridge
    return bridge
  }

  private createDynamicIslandDriver(): NativePluginDriver {
    if (this.islandDriver) return this.islandDriver
    const driver: NativePluginDriver = {
      id: DYNAMIC_ISLAND_PLUGIN_ID,
      getRunState: () => this.islandBridge?.state() ?? { state: 'off' },
      sync: ({ installed, enabled }) => {
        const active = installed && enabled
        this.syncIslandNotificationSetting(active)
        if (this.platform !== 'darwin') {
          this.syncLiveActivityDemand()
          return
        }
        if (active) {
          this.islandWindowShown = true
        }
        if (active || this.islandBridge) {
          const bridge = this.ensureIslandBridge()
          if (this.islandWindowShown) bridge.firstWindowShown()
          bridge.settingsChanged()
        }
        this.syncLiveActivityDemand()
      },
      restart: async ({ installed, enabled }) => {
        if (!installed || this.platform !== 'darwin') return
        if (enabled) {
          this.islandWindowShown = true
          this.syncIslandNotificationSetting(true)
        }
        const bridge = this.ensureIslandBridge()
        if (this.islandWindowShown) bridge.firstWindowShown()
        if (bridge.state().state === 'failed') {
          bridge.retry()
          return
        }
        await bridge.stopAndWait()
        bridge.settingsChanged()
      },
      stop: async () => {
        this.syncIslandNotificationSetting(false)
        if (this.islandBridge) {
          await this.islandBridge.stopAndWait()
        }
        this.syncLiveActivityDemand()
      },
    }
    this.islandDriver = driver
    return driver
  }

  /**
   * Returns whether AgentHost should currently emit `host:live-activity` snapshots.
   * Enabled when remote access, a live-activity consumer, or macOS Dynamic Island is active.
   */
  shouldEnableLiveActivity(): boolean {
    if (this.closed) return false
    if (this.options.onLiveActivity || this.liveActivitySubscribers.size > 0) return true
    const snap = this.settings.snapshot()
    if (snap.remote.enabled) return true
    if (
      this.platform === 'darwin' &&
      this.effectiveIslandSettingEnabled() &&
      Boolean(this.pluginHost?.isEnabled(DYNAMIC_ISLAND_PLUGIN_ID))
    ) {
      return true
    }
    return false
  }

  /** Re-evaluates whether AgentHost needs to emit `host:live-activity` snapshots. */
  syncLiveActivityDemand(): void {
    if (this.closed || !this.islandLocalHost) return
    this.islandLocalHost.setLiveActivityEnabled(this.shouldEnableLiveActivity())
  }

  /**
   * Binds the live local `AgentHost` for macOS Dynamic Island feeds and `host:live-activity`.
   * On macOS, initializes `ClientNativePluginHost` and starts Dynamic Island if already enabled.
   * On non-macOS platforms, binds live-activity demand without spawning any island helper.
   */
  bindHost(host: IslandLocalHost): () => void {
    this.islandLocalHost = host
    this.islandWindowShown = true
    this.syncLiveActivityDemand()

    const initOnDarwin =
      this.platform === 'darwin' && !this.closed && !this.hasCustomDriver(DYNAMIC_ISLAND_PLUGIN_ID)
    if (initOnDarwin) {
      void this.ensurePluginHostReady()
        .then((plugins) => {
          if (this.closed || this.islandLocalHost !== host) return
          const hasSnapshot = this.options.islandSnapshot !== null
          const enabled =
            plugins.isEnabled(DYNAMIC_ISLAND_PLUGIN_ID) && this.effectiveIslandSettingEnabled()
          if (enabled || hasSnapshot) {
            const bridge = this.ensureIslandBridge(hasSnapshot)
            bridge.firstWindowShown()
            bridge.localHostReady()
          }
          this.syncLiveActivityDemand()
        })
        .catch(() => {})
    }

    return () => {
      if (this.islandLocalHost !== host) return
      this.islandLocalHost = null
      this.islandBridge?.localHostDown()
    }
  }

  /** Notifies Dynamic Island and live-activity demand after notification or appearance edits. */
  notifyIslandSettingsChanged(): void {
    if (this.closed) return
    if (!this.syncingIslandSetting) {
      this.islandSettingOverride = null
    }
    setHostI18nLocale(this.resolveLocale())
    this.islandBridge?.settingsChanged()
    this.syncLiveActivityDemand()
  }

  /** Returns the current macOS Dynamic Island helper runtime state (`off` on non-macOS). */
  islandState(): IslandState {
    if (this.platform !== 'darwin' || this.closed) return { state: 'off' }
    return this.islandBridge?.state() ?? { state: 'off' }
  }

  /** Retries a failed Dynamic Island helper after repeated crashes. */
  retryDynamicIsland(): void {
    if (this.platform !== 'darwin' || this.closed) return
    this.islandBridge?.retry()
  }

  /** Subscribes to `host:live-activity` snapshots forwarded through `handleEvent`. */
  subscribeLiveActivity(listener: (activity: HostActivitySnapshot) => void): () => void {
    this.liveActivitySubscribers.add(listener)
    this.syncLiveActivityDemand()
    if (this.lastLiveActivity) {
      listener(this.lastLiveActivity)
    }
    return () => {
      this.liveActivitySubscribers.delete(listener)
      this.syncLiveActivityDemand()
    }
  }

  /** Returns the latest `host:live-activity` snapshot received from AgentHost, if any. */
  latestLiveActivity(): HostActivitySnapshot | null {
    return this.lastLiveActivity
  }

  /**
   * Routes a local `host:attention` event to macOS Dynamic Island.
   * Returns `true` when Dynamic Island is actively running and took over visual presentation
   * (so callers may play sound without showing a duplicate desktop banner).
   */
  handleIslandAttention(message: HostToMain): boolean {
    if (this.closed || this.platform !== 'darwin' || message.type !== 'host:attention') {
      return false
    }
    const bridge = this.islandBridge
    if (!bridge) return false
    bridge.attention(message)
    return bridge.shows(message)
  }

  private activeInstallSignal(): AbortSignal | undefined {
    if (this.activeInstallKind === 'protocol-bridge') return this.bridgeInstallAbort?.signal
    if (this.activeInstallKind === 'native-plugin') return this.nativePluginInstallAbort?.signal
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
      const islandEntry = createDynamicIslandManifestEntry(DEFAULT_DYNAMIC_ISLAND_VERSION)
      // Restrict catalog to official Tier 3 plugins (Dynamic Island on macOS and Protocol Bridge).
      // Return empty string (non-nullish) from bundledSource so ClientNativePluginHost never falls
      // back to unverified local dev binaries.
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
        initialCatalog: [islandEntry],
        channelPluginIds: [DYNAMIC_ISLAND_PLUGIN_ID],
        hostProtocolVersion: (id) => this.hostProtocolVersionFn(id),
        ...(this.options.recalls ? { recalls: this.options.recalls } : {}),
        log: SILENT_PLUGIN_LOGGER,
        now: this.now,
      })
      registerProtocolBridge(host, {
        appVersion: this.appVersion,
        platform: this.platform,
        arch: this.arch,
      })
      if (!this.hasCustomDriver(DYNAMIC_ISLAND_PLUGIN_ID)) {
        host.registerDriver(this.createDynamicIslandDriver())
      }
      for (const extraDriver of this.options.drivers ?? []) {
        host.registerDriver(extraDriver)
      }
      this.unsubNativePlugins = host.onChanged((snapshot) => {
        this.emitNativePluginsSnapshot(snapshot)
      })
      this.pluginHost = host
    }

    if (!this.pluginHostReady) {
      const host = this.pluginHost
      this.pluginHostReady = (async () => {
        await host.init()
        // Scrub any pre-existing on-disk enabled=true so a prior/external registry flag can
        // never persist or auto-enable Protocol Bridge.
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
    pluginId: typeof PROTOCOL_BRIDGE_PLUGIN_ID,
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
    pluginId: typeof PROTOCOL_BRIDGE_PLUGIN_ID,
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
    pluginId: typeof PROTOCOL_BRIDGE_PLUGIN_ID,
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

    const expectedBinary = protocolBridgeFile(this.platform as Platform)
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

    return {
      kind: 'ok',
      component: {
        version: signedEntry.version,
        binaryName: signedEntry.binaryName,
        binaryPath,
        sha256: verified.sha256,
        sizeBytes: verified.sizeBytes,
        permissions: [],
      },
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

    const reason: WireProviderBridgeReason | undefined =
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

  /** Subscribes to pushed provider-bridge snapshots (`token = 0`). */
  subscribeProviderBridge(listener: (snapshot: WireProviderBridgeSnapshot) => void): () => void {
    this.bridgeSubscribers.add(listener)
    return () => {
      this.bridgeSubscribers.delete(listener)
    }
  }

  /** Returns sanitized local platform, architecture, and host display name metadata. */
  nativeHostInfo(): { platform: NodeJS.Platform; arch: string; hostName: string } {
    return {
      platform: this.platform,
      arch: this.arch,
      hostName: this.resolveHostName(),
    }
  }

  private emitNativePluginsSnapshot(snapshot: NativePluginsSnapshot): void {
    if (this.closed) return
    for (const listener of [...this.nativePluginSubscribers]) {
      try {
        listener(snapshot)
      } catch {
        // Isolate subscriber errors from host state updates.
      }
    }
  }

  /** Subscribes to Tier 3 native plugin snapshots pushed by `ClientNativePluginHost`. */
  subscribeNativePlugins(listener: (snapshot: NativePluginsSnapshot) => void): () => void {
    this.nativePluginSubscribers.add(listener)
    return () => {
      this.nativePluginSubscribers.delete(listener)
    }
  }

  private isAnyNativeInstallBusy(): boolean {
    return (
      this.activeInstallKind !== null ||
      this.bridgeInstallInFlight !== null ||
      this.nativePluginOpInFlight !== null ||
      this.bridgePhase === 'installing'
    )
  }

  /** Lists all Tier 3 native plugins compatible with this computer. */
  async listNativePlugins(): Promise<NativePluginRecord[]> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    return host.list()
  }

  /** Returns a single Tier 3 native plugin record, or null if unknown/incompatible. */
  async getNativePlugin(id: NativePluginId): Promise<NativePluginRecord | null> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id)) throw new PreviewError('invalid_request')
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    return host.get(id)
  }

  private async fetchVerifiedGenericChannelOrReleaseEntry(
    pluginId: NativePluginId,
    host: ClientNativePluginHost,
    signal: AbortSignal,
  ): Promise<
    | { ok: true; entry: NativePluginManifestEntry; rawManifest: CachedSignedManifest }
    | { ok: false; error: PreviewError }
  > {
    const fetcher = this.createAbortableFetcher()
    const route = this.downloadRoute()
    const hostProtocol = this.hostProtocolVersionFn(pluginId)
    let networkErr = false

    try {
      const { manifest } = await fetchSignedChannelManifest({
        pluginId,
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
      if (!compatible) return { ok: false, error: new PreviewError('conflict') }
      if (!compatible.official || compatible.sha256.toLowerCase() === PLACEHOLDER_SHA256) {
        return { ok: false, error: new PreviewError('operation_restricted') }
      }
      const applied = host.applySignedChannelManifest(manifest)
      if (!applied) return { ok: false, error: new PreviewError('conflict') }
      return { ok: true, entry: applied, rawManifest: manifest }
    } catch (error) {
      if (signal.aborted || isAbortError(error)) throw error
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        return { ok: false, error: new PreviewError('operation_restricted') }
      }
      if (error instanceof NativePluginError && error.code === 'network') {
        networkErr = true
      }
    }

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
          entry.id === pluginId &&
          isNativePluginCompatible(entry, this.platform, this.arch, { headlessOnly: false }),
      )
      if (!matching) return { ok: false, error: new PreviewError('not_found') }
      if (!matching.official || matching.sha256.toLowerCase() === PLACEHOLDER_SHA256) {
        return { ok: false, error: new PreviewError('operation_restricted') }
      }
      host.registerEntry(matching, { signed: true })
      return { ok: true, entry: matching, rawManifest: manifest }
    } catch (error) {
      if (signal.aborted || isAbortError(error)) throw error
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        return { ok: false, error: new PreviewError('operation_restricted') }
      }
      if (networkErr || (error instanceof NativePluginError && error.code === 'network')) {
        return { ok: false, error: new PreviewError('request_failed') }
      }
      return { ok: false, error: new PreviewError('request_failed') }
    }
  }

  /** Applies an updated plugin recall list to `ClientNativePluginHost`. */
  async applyNativePluginRecalls(list: PluginRecallList): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    await host.applyRecalls(list)
  }

  /**
   * Installs a compatible official Tier 3 native plugin through `ClientNativePluginHost`
   * after Ed25519 manifest verification and SHA-256 verification. Preserves non-auto-enable
   * invariants for Remote Desktop and Protocol Bridge.
   */
  async installNativePlugin(
    id: NativePluginId,
    onProgress?: (progress: NativePluginInstallProgress) => void,
    acceptRecall?: string,
  ): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id)) throw new PreviewError('invalid_request')
    if (this.isAnyNativeInstallBusy()) throw new PreviewError('session_busy')

    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!host.get(id)) throw new PreviewError('not_found')
    if (this.isAnyNativeInstallBusy()) throw new PreviewError('session_busy')

    const controller = new AbortController()
    this.activeInstallKind = 'native-plugin'
    this.nativePluginInstallAbort = controller

    let resultRecord: NativePluginRecord | null = null
    const run = (async (): Promise<void> => {
      if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
        const selected = await this.fetchVerifiedProtocolBridgeEntry(host, controller.signal)
        if (!selected.ok) {
          throw new PreviewError(
            selected.reason === 'signature_invalid' ? 'operation_restricted' : 'request_failed',
          )
        }
        await host.install(PROTOCOL_BRIDGE_PLUGIN_ID, onProgress, acceptRecall)
        await host.setEnabled(PROTOCOL_BRIDGE_PLUGIN_ID, false)
        const persistedDisabled = await this.verifyRegistryDisabledOnDisk(PROTOCOL_BRIDGE_PLUGIN_ID)
        if (!persistedDisabled) {
          throw new PreviewError('request_failed')
        }
        await this.writeCachedSignedManifest(PROTOCOL_BRIDGE_PLUGIN_ID, selected.rawManifest)
        await this.refreshProtocolBridgeStateFromDisk()
        if (!this.verifiedProtocolBridge) {
          throw new PreviewError('request_failed')
        }
        this.emitBridgeIfChanged()
      } else {
        const selected = await this.fetchVerifiedGenericChannelOrReleaseEntry(
          id,
          host,
          controller.signal,
        )
        if (!selected.ok) throw selected.error
        await host.install(id, onProgress, acceptRecall)
      }
      resultRecord = host.get(id)
    })()

    this.nativePluginOpInFlight = run
    try {
      await run
    } catch (error) {
      if (error instanceof PreviewError) throw error
      if (error instanceof NativePluginError) {
        if (error.code === 'not_found') throw new PreviewError('not_found')
        if (error.code === 'untrusted') throw new PreviewError('operation_restricted')
        if (error.code === 'invalid') throw new PreviewError('invalid_request')
      }
      throw new PreviewError('request_failed')
    } finally {
      if (this.activeInstallKind === 'native-plugin') this.activeInstallKind = null
      if (this.nativePluginInstallAbort === controller) this.nativePluginInstallAbort = null
      if (this.nativePluginOpInFlight === run) this.nativePluginOpInFlight = null
    }

    if (this.closed || !resultRecord) throw new PreviewError('request_failed')
    return resultRecord
  }

  /** Toggles an installed Tier 3 native plugin on or off. On-demand plugins reject toggling. */
  async setNativePluginEnabled(
    id: NativePluginId,
    enabled: boolean,
    acceptRecall?: string,
  ): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id) || typeof enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
      throw new PreviewError('operation_restricted')
    }
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    const current = host.get(id)
    if (!current) throw new PreviewError('not_found')
    if (current.installState !== 'installed') {
      throw new PreviewError('not_found')
    }

    try {
      return await host.setEnabled(id, enabled, acceptRecall)
    } catch (error) {
      if (error instanceof NativePluginError && error.code === 'not_found') {
        throw new PreviewError('not_found')
      }
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        throw new PreviewError('operation_restricted')
      }
      throw new PreviewError('request_failed')
    }
  }

  /** Restarts an installed Tier 3 native plugin. On-demand plugins reject manual restart. */
  async restartNativePlugin(id: NativePluginId): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id)) throw new PreviewError('invalid_request')
    if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
      throw new PreviewError('operation_restricted')
    }
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    const current = host.get(id)
    if (!current || current.installState !== 'installed') {
      throw new PreviewError('not_found')
    }
    try {
      return await host.restart(id)
    } catch (error) {
      if (error instanceof NativePluginError && error.code === 'not_found') {
        throw new PreviewError('not_found')
      }
      throw new PreviewError('request_failed')
    }
  }

  /** Checks signed remote channels for updates to one or all compatible Tier 3 native plugins. */
  async checkNativePluginUpdates(id?: NativePluginId): Promise<NativePluginRecord[]> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== undefined && !isNativePluginId(id)) {
      throw new PreviewError('invalid_request')
    }
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== undefined && !host.get(id)) {
      throw new PreviewError('not_found')
    }
    try {
      return await host.checkForUpdates(id)
    } catch (error) {
      if (error instanceof NativePluginError && error.code === 'untrusted') {
        throw new PreviewError('operation_restricted')
      }
      throw new PreviewError('request_failed')
    }
  }

  /** Updates an installed Tier 3 native plugin in place via `ClientNativePluginHost`. */
  async updateNativePlugin(
    id: NativePluginId,
    onProgress?: (progress: NativePluginInstallProgress) => void,
  ): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id)) throw new PreviewError('invalid_request')
    if (this.isAnyNativeInstallBusy()) throw new PreviewError('session_busy')

    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    const current = host.get(id)
    if (!current || current.installState !== 'installed') {
      throw new PreviewError('not_found')
    }

    const controller = new AbortController()
    this.activeInstallKind = 'native-plugin'
    this.nativePluginInstallAbort = controller

    let updated: NativePluginRecord | null = null
    const run = (async (): Promise<void> => {
      if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
        const selected = await this.fetchVerifiedProtocolBridgeEntry(host, controller.signal)
        if (!selected.ok) {
          throw new PreviewError(
            selected.reason === 'signature_invalid' ? 'operation_restricted' : 'request_failed',
          )
        }
        updated = await host.update(PROTOCOL_BRIDGE_PLUGIN_ID, onProgress)
        await host.setEnabled(PROTOCOL_BRIDGE_PLUGIN_ID, false)
        await this.writeCachedSignedManifest(PROTOCOL_BRIDGE_PLUGIN_ID, selected.rawManifest)
        await this.refreshProtocolBridgeStateFromDisk()
        this.emitBridgeIfChanged()
      } else {
        updated = await host.update(id, onProgress)
      }
    })()

    this.nativePluginOpInFlight = run
    try {
      await run
    } catch (error) {
      if (error instanceof PreviewError) throw error
      if (error instanceof NativePluginError) {
        if (error.code === 'not_found') throw new PreviewError('not_found')
        if (error.code === 'untrusted') throw new PreviewError('operation_restricted')
      }
      throw new PreviewError('request_failed')
    } finally {
      if (this.activeInstallKind === 'native-plugin') this.activeInstallKind = null
      if (this.nativePluginInstallAbort === controller) this.nativePluginInstallAbort = null
      if (this.nativePluginOpInFlight === run) this.nativePluginOpInFlight = null
    }

    if (this.closed || !updated) throw new PreviewError('request_failed')
    return updated
  }

  /** Queues or cancels a deferred update while active sessions are running. */
  async deferNativePluginUpdate(id: NativePluginId, defer: boolean): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id) || typeof defer !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!host.get(id)) throw new PreviewError('not_found')
    try {
      return host.deferUpdate(id, defer)
    } catch (error) {
      if (error instanceof NativePluginError && error.code === 'not_found') {
        throw new PreviewError('not_found')
      }
      throw new PreviewError('request_failed')
    }
  }

  /** Rolls back an installed Tier 3 native plugin to its retained previous version. */
  async rollbackNativePlugin(id: NativePluginId): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id)) throw new PreviewError('invalid_request')
    if (this.isAnyNativeInstallBusy()) throw new PreviewError('session_busy')
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    const current = host.get(id)
    if (!current || current.installState !== 'installed') {
      throw new PreviewError('not_found')
    }
    try {
      const rolled = await host.rollback(id)
      if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
        await this.refreshProtocolBridgeStateFromDisk()
        this.emitBridgeIfChanged()
      }
      return rolled
    } catch (error) {
      if (error instanceof NativePluginError && error.code === 'not_found') {
        throw new PreviewError('not_found')
      }
      throw new PreviewError('request_failed')
    }
  }

  /** Uninstalls a Tier 3 native plugin, stopping active sessions and removing managed files. */
  async uninstallNativePlugin(id: NativePluginId): Promise<NativePluginRecord> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!isNativePluginId(id)) throw new PreviewError('invalid_request')
    const host = await this.ensurePluginHostReady()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!host.get(id)) throw new PreviewError('not_found')

    if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
      await this.cancelProviderBridgeInstall()
      this.verifiedProtocolBridge = null
      this.bridgeDiskReason = undefined
    }

    try {
      const removed = await host.uninstall(id)
      if (id === PROTOCOL_BRIDGE_PLUGIN_ID) {
        this.emitBridgeIfChanged()
      }
      return removed
    } catch (error) {
      if (error instanceof NativePluginError && error.code === 'not_found') {
        throw new PreviewError('not_found')
      }
      throw new PreviewError('request_failed')
    }
  }

  /**
   * Intercepts `host:protocol-bridge` (aligned with upstream `main/agent-host.ts` and
   * `ensureProtocolBridge`). Reuses a cryptographically verified cached binary at the pinned
   * version with zero network; otherwise downloads, Ed25519/SHA-256 verifies, installs (replacing
   * missing/corrupt/outdated files), streams `0..100` progress via `protocolBridgeProgress`, and
   * settles every `callId` exactly once with upstream-consistent `ProtocolBridgeFailureCode`.
   */
  handleEvent(host: ProtocolBridgeCallHost, message: HostToMain): boolean {
    if (message.type === 'host:live-activity') {
      if (this.closed) return true
      this.lastLiveActivity = message.activity
      this.options.onLiveActivity?.(message.activity)
      for (const listener of [...this.liveActivitySubscribers]) {
        try {
          listener(message.activity)
        } catch {
          // Isolate subscriber errors from host event dispatch.
        }
      }
      return true
    }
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
    const onProgress = (percent: number): void => {
      if (settled || this.closed) return
      try {
        host.protocolBridgeProgress(callId, percent)
      } catch {
        // Ignore host progress errors during teardown.
      }
    }
    void this.ensureProtocolBridgeResult(onProgress).then(
      (answer) => pending.settle(answer),
      (error: unknown) => pending.settle({ path: null, error: protocolBridgeFailure(error) }),
    )
    return true
  }

  /**
   * Ensures the official signed protocol converter matching the pinned version is installed
   * and verified on disk, downloading/replacing it on demand and returning its binary path.
   */
  async ensureProtocolBridge(onProgress?: (percent: number) => void): Promise<string> {
    const result = await this.ensureProtocolBridgeResult(onProgress)
    if (result.path) return result.path
    const failure = result.error ?? {
      code: 'unknown' as const,
      message: 'Could not install the protocol converter.',
    }
    if (failure.code === 'unknown') {
      throw new Error(failure.message)
    }
    throw new NativePluginError(failure.code, failure.message)
  }

  /**
   * Ensures the official signed protocol converter is installed and returns the resulting
   * bridge snapshot (preserving any failure reason such as `signature_invalid` or `offline`).
   */
  async ensureProviderBridge(): Promise<WireProviderBridgeSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.ensureProtocolBridgeResult()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.bridgePhase === 'idle') {
      return {
        revision: this.bridgeRevision,
        ...this.buildBridgeBody(),
      }
    }
    return this.commitBridgeSnapshot(true)!
  }

  private emitBridgeProgressPercent(percent: number): void {
    const clamped = Math.max(0, Math.min(100, Math.round(percent)))
    for (const listener of [...this.bridgeProgressListeners]) {
      try {
        listener(clamped)
      } catch {
        // Never allow a single progress listener failure to interrupt install.
      }
    }
  }

  private async ensureProtocolBridgeResult(
    onProgress?: (percent: number) => void,
  ): Promise<BridgeResolveResult> {
    if (this.closed) {
      return {
        path: null,
        error: {
          code: 'not_found',
          message: 'The protocol converter is unavailable while shutting down.',
        },
      }
    }
    if (!this.bridgeSupported) {
      return {
        path: null,
        error: {
          code: 'invalid',
          message: 'The protocol converter does not run on this system.',
        },
      }
    }

    let listener: ((percent: number) => void) | null = null
    if (onProgress) {
      let lastPercent = -1
      listener = (percent: number) => {
        if (percent <= lastPercent) return
        lastPercent = percent
        onProgress(percent)
      }
      this.bridgeProgressListeners.add(listener)
    }

    try {
      if (this.bridgeEnsureInFlight) {
        return await this.bridgeEnsureInFlight
      }

      const startGen = this.bridgeOperationGen
      const work = (async (): Promise<BridgeResolveResult> => {
        // Wait for any unrelated native install touching shared registry.json before inspecting.
        while (this.nativePluginOpInFlight !== null) {
          await Promise.allSettled([this.nativePluginOpInFlight ?? Promise.resolve()])
          if (this.closed) {
            return {
              path: null,
              error: {
                code: 'not_found',
                message: 'The protocol converter is unavailable while shutting down.',
              },
            }
          }
          if (this.bridgeOperationGen !== startGen) {
            return {
              path: null,
              error: {
                code: 'not_found',
                message: 'Protocol converter installation was cancelled.',
              },
            }
          }
        }

        // Reuse an already in-flight manual or automatic bridge install cleanly.
        if (this.bridgeInstallInFlight) {
          return await this.bridgeInstallInFlight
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
        if (this.bridgeOperationGen !== startGen) {
          return {
            path: null,
            error: {
              code: 'not_found',
              message: 'Protocol converter installation was cancelled.',
            },
          }
        }

        if (inspected.kind === 'ok') {
          const recalled = this.pluginHost?.get(PROTOCOL_BRIDGE_PLUGIN_ID)?.recall?.stopped
          if (recalled) {
            this.logWriter('warn', 'sharing', 'protocol_bridge_untrusted')
            return {
              path: null,
              error: {
                code: 'untrusted',
                message: 'The protocol converter has been recalled for safety.',
              },
            }
          }
          this.verifiedProtocolBridge = inspected.component
          this.bridgeDiskReason = undefined
          if (this.bridgePhase !== 'ready') {
            this.bridgePhase = 'ready'
            this.bridgeFailureReason = undefined
            this.emitBridgeIfChanged()
          }
          return { path: inspected.component.binaryPath, error: null }
        }

        if (inspected.kind === 'corrupt') {
          if (inspected.reason === 'signature_invalid') {
            this.logWriter('warn', 'sharing', 'protocol_bridge_untrusted')
          } else if (inspected.reason === 'version_mismatch') {
            this.logWriter('warn', 'sharing', 'protocol_bridge_version_mismatch')
          } else {
            this.logWriter('warn', 'sharing', 'protocol_bridge_integrity_failed')
          }
        } else {
          this.logWriter('info', 'sharing', 'protocol_bridge_not_installed')
        }

        return await this.executeProtocolBridgeInstall()
      })().finally(() => {
        if (this.bridgeEnsureInFlight === work) this.bridgeEnsureInFlight = null
      })

      this.bridgeEnsureInFlight = work
      return await work
    } finally {
      if (listener) this.bridgeProgressListeners.delete(listener)
    }
  }

  private isBridgeInstallBusy(): boolean {
    return (
      this.activeInstallKind !== null ||
      this.bridgeInstallInFlight !== null ||
      this.bridgePhase === 'installing'
    )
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
   * Installs the official signed protocol converter matching the pinned repo version.
   * Mutually exclusive with desktop sharing installation to keep the shared `registry.json`
   * consistent, without blocking `stop()` on desktop sharing.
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

    await this.executeProtocolBridgeInstall()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.bridgePhase === 'idle') {
      return {
        revision: this.bridgeRevision,
        ...this.buildBridgeBody(),
      }
    }
    return this.commitBridgeSnapshot(true)!
  }

  private async executeProtocolBridgeInstall(): Promise<BridgeResolveResult> {
    if (this.closed) {
      return {
        path: null,
        error: {
          code: 'not_found',
          message: 'The protocol converter is unavailable while shutting down.',
        },
      }
    }
    if (!this.bridgeSupported) {
      this.bridgePhase = 'failed'
      this.bridgeFailureReason = 'unsupported'
      this.emitBridgeIfChanged()
      return {
        path: null,
        error: {
          code: 'invalid',
          message: 'The protocol converter does not run on this system.',
        },
      }
    }
    if (this.bridgeInstallInFlight) {
      return await this.bridgeInstallInFlight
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
    this.emitBridgeProgressPercent(0)

    const run = (async (): Promise<BridgeResolveResult> => {
      const host = await this.ensurePluginHostReady()
      if (aborted()) {
        return {
          path: null,
          error: {
            code: 'not_found',
            message: this.closed
              ? 'The protocol converter is unavailable while shutting down.'
              : 'Protocol converter installation was cancelled.',
          },
        }
      }

      const record = host.get(PROTOCOL_BRIDGE_PLUGIN_ID)
      if (record?.recall?.stopped) {
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = 'signature_invalid'
        this.logWriter('warn', 'sharing', 'protocol_bridge_untrusted')
        this.emitBridgeIfChanged()
        return {
          path: null,
          error: {
            code: 'untrusted',
            message: 'The protocol converter has been recalled for safety.',
          },
        }
      }

      const selected = await this.fetchVerifiedProtocolBridgeEntry(host, controller.signal)
      if (aborted()) {
        return {
          path: null,
          error: {
            code: 'not_found',
            message: this.closed
              ? 'The protocol converter is unavailable while shutting down.'
              : 'Protocol converter installation was cancelled.',
          },
        }
      }
      if (!selected.ok) {
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = selected.reason
        this.logWriter(
          'warn',
          'sharing',
          selected.reason === 'version_mismatch'
            ? 'protocol_bridge_version_mismatch'
            : selected.reason === 'signature_invalid'
              ? 'protocol_bridge_untrusted'
              : 'protocol_bridge_install_failed',
        )
        this.emitBridgeIfChanged()
        return { path: null, error: protocolBridgeFailure(selected.error) }
      }

      const onProgress = (progress: NativePluginInstallProgress): void => {
        if (aborted() || this.bridgePhase !== 'installing') return
        const pct = Math.max(0, Math.min(100, Math.round(progress.percent)))
        const normalized = pct / 100
        if (this.bridgeInstallProgress !== normalized) {
          this.bridgeInstallProgress = normalized
          this.emitBridgeIfChanged()
        }
        this.emitBridgeProgressPercent(pct)
      }

      await host.install(PROTOCOL_BRIDGE_PLUGIN_ID, onProgress)

      // Never persist enabled=true in registry.json; protocol-bridge is invoked on demand only.
      try {
        await host.setEnabled(PROTOCOL_BRIDGE_PLUGIN_ID, false)
        const persistedDisabled = await this.verifyRegistryDisabledOnDisk(PROTOCOL_BRIDGE_PLUGIN_ID)
        if (!persistedDisabled) {
          throw new NativePluginError('io', 'Failed to persist disabled state for protocol bridge')
        }
      } catch (error) {
        this.logWriter('error', 'sharing', 'protocol_bridge_disable_failed')
        if (aborted()) {
          return {
            path: null,
            error: {
              code: 'not_found',
              message: this.closed
                ? 'The protocol converter is unavailable while shutting down.'
                : 'Protocol converter installation was cancelled.',
            },
          }
        }
        this.verifiedProtocolBridge = null
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = 'install_failed'
        this.emitBridgeIfChanged()
        return {
          path: null,
          error: protocolBridgeFailure(
            error instanceof NativePluginError
              ? error
              : new NativePluginError('io', 'Failed to persist disabled state for protocol bridge'),
          ),
        }
      }

      if (aborted()) {
        return {
          path: null,
          error: {
            code: 'not_found',
            message: this.closed
              ? 'The protocol converter is unavailable while shutting down.'
              : 'Protocol converter installation was cancelled.',
          },
        }
      }

      try {
        await this.writeCachedSignedManifest(PROTOCOL_BRIDGE_PLUGIN_ID, selected.rawManifest)
      } catch (error) {
        this.logWriter('error', 'sharing', 'protocol_bridge_install_failed')
        if (aborted()) {
          return {
            path: null,
            error: {
              code: 'not_found',
              message: this.closed
                ? 'The protocol converter is unavailable while shutting down.'
                : 'Protocol converter installation was cancelled.',
            },
          }
        }
        this.verifiedProtocolBridge = null
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = 'install_failed'
        this.emitBridgeIfChanged()
        return {
          path: null,
          error: protocolBridgeFailure(
            error instanceof NativePluginError
              ? error
              : new NativePluginError('io', 'Could not cache the signed protocol bridge manifest.'),
          ),
        }
      }

      if (aborted()) {
        return {
          path: null,
          error: {
            code: 'not_found',
            message: this.closed
              ? 'The protocol converter is unavailable while shutting down.'
              : 'Protocol converter installation was cancelled.',
          },
        }
      }

      await this.refreshProtocolBridgeStateFromDisk()
      if (aborted()) {
        return {
          path: null,
          error: {
            code: 'not_found',
            message: this.closed
              ? 'The protocol converter is unavailable while shutting down.'
              : 'Protocol converter installation was cancelled.',
          },
        }
      }

      if (this.verifiedProtocolBridge === null) {
        const diskReason = this.bridgeDiskReason ?? 'verification_failed'
        this.bridgePhase = 'failed'
        this.bridgeInstallProgress = undefined
        this.bridgeFailureReason = diskReason
        this.logWriter('warn', 'sharing', 'protocol_bridge_install_failed')
        this.emitBridgeIfChanged()
        const code: ProtocolBridgeFailureCode =
          diskReason === 'signature_invalid'
            ? 'untrusted'
            : diskReason === 'version_mismatch'
              ? 'invalid'
              : 'integrity'
        return {
          path: null,
          error: {
            code,
            message: 'Installed protocol converter failed post-install verification.',
          },
        }
      }

      this.bridgePhase = 'ready'
      this.bridgeInstallProgress = undefined
      this.bridgeFailureReason = undefined
      this.emitBridgeProgressPercent(100)
      this.emitBridgeIfChanged()
      return { path: this.verifiedProtocolBridge.binaryPath, error: null }
    })().catch((error: unknown): BridgeResolveResult => {
      if (aborted() || isAbortError(error) || controller.signal.aborted) {
        this.logWriter('info', 'sharing', 'protocol_bridge_install_aborted')
        return {
          path: null,
          error: {
            code: 'not_found',
            message: this.closed
              ? 'The protocol converter is unavailable while shutting down.'
              : 'Protocol converter installation was cancelled.',
          },
        }
      }
      this.bridgePhase = 'failed'
      this.bridgeInstallProgress = undefined
      this.bridgeFailureReason = mapInstallErrorToReason(error)
      this.logWriter('warn', 'sharing', 'protocol_bridge_install_failed')
      this.emitBridgeIfChanged()
      return { path: null, error: protocolBridgeFailure(error) }
    })

    this.bridgeInstallInFlight = run
    try {
      return await run
    } finally {
      if (this.activeInstallKind === 'protocol-bridge') this.activeInstallKind = null
      if (this.bridgeInstallInFlight === run) this.bridgeInstallInFlight = null
      if (this.bridgeInstallAbort === controller) this.bridgeInstallAbort = null
    }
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
    | { ok: false; reason: WireProviderBridgeReason; error: NativePluginError }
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
        return {
          ok: false,
          reason: 'version_mismatch',
          error: new NativePluginError(
            'not_found',
            'The release manifest does not include a protocol converter for this system.',
          ),
        }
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
        const code: ProtocolBridgeFailureCode =
          checked.reason === 'signature_invalid'
            ? 'untrusted'
            : checked.reason === 'version_mismatch'
              ? 'invalid'
              : 'integrity'
        return {
          ok: false,
          reason: checked.reason,
          error: new NativePluginError(
            code,
            'The protocol converter manifest entry does not match this Oinas build.',
          ),
        }
      }
      host.registerEntry(checked.entry, { signed: true })
      return { ok: true, entry: checked.entry, rawManifest: manifest }
    } catch (error) {
      if (signal.aborted || isAbortError(error)) throw error
      if (error instanceof NativePluginError) {
        if (error.code === 'untrusted') {
          return { ok: false, reason: 'signature_invalid', error }
        }
        if (error.code === 'invalid') {
          return { ok: false, reason: 'version_mismatch', error }
        }
        if (error.code === 'network') {
          return { ok: false, reason: 'offline', error }
        }
        return { ok: false, reason: mapInstallErrorToReason(error), error }
      }
      return {
        ok: false,
        reason: mapInstallErrorToReason(error),
        error: new NativePluginError(
          'network',
          error instanceof Error ? error.message : String(error),
        ),
      }
    }
  }

  /** Idempotently shuts down installs, settles bridge calls, and disposes hosts. */
  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.bridgeOperationGen++
    this.bridgeSubscribers.clear()
    this.bridgeProgressListeners.clear()
    this.nativePluginSubscribers.clear()

    const bridgeAbort = this.bridgeInstallAbort
    this.bridgeInstallAbort = null
    bridgeAbort?.abort()

    const nativeAbort = this.nativePluginInstallAbort
    this.nativePluginInstallAbort = null
    nativeAbort?.abort()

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

    this.unsubNativePlugins?.()
    this.unsubNativePlugins = null

    await Promise.allSettled([
      this.bridgeInstallInFlight ?? Promise.resolve(),
      this.bridgeEnsureInFlight ?? Promise.resolve(),
      this.nativePluginOpInFlight ?? Promise.resolve(),
    ])

    const plugins = this.pluginHost
    this.pluginHost = null
    this.pluginHostReady = null
    if (plugins) {
      await plugins.dispose().catch(() => {})
    }

    this.islandLocalHost = null
    this.islandWindowShown = false
    this.islandSettingOverride = null
    this.lastLiveActivity = null
    this.liveActivitySubscribers.clear()
    const island = this.islandBridge
    this.islandBridge = null
    this.islandDriver = null
    this.islandSnapshotWriter = null
    if (island) {
      await island.stopAndWait().catch(() => {})
      island.quit()
    }
  }
}

// Re-export the unified confirmation-free bridge service so existing callers keep working
// until live-services.ts imports LiveProviderBridgeService directly.
export { LiveProviderBridgeService as ProviderBridgeService } from './live-provider-bridge'
