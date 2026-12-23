// Standalone Marketplace sub-service for Tier 3 client native plugins (Remote Desktop,
// Protocol converter, Dynamic Island, etc.) and read-only listing of agent-owned plugins
// (`market.ownPlugins` for Claude Code and Codex).
//
// Reuses `LiveNative` / `ClientNativePluginHost` for signed Tier 3 binary management and
// `AgentHost`'s `market.ownPlugins` for read-only agent plugin discovery. Never calls any
// `REMOVED_PLUGIN_METHODS` (`market.plugins`, etc.) and never leaks raw paths, URLs, or secrets.

import path from 'node:path'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { defaultStopShortcut } from '@shared/computer-use'
import type { AgentOwnPlugin } from '@shared/marketplace'
import {
  DYNAMIC_ISLAND_PLUGIN_ID,
  formatNativePluginBytes,
  isNativePluginId,
  nativePluginLocaleText,
  PROTOCOL_BRIDGE_PLUGIN_ID,
  REMOTE_DESKTOP_PLUGIN_ID,
  sharesScreen,
  type NativePluginFailureReason,
  type NativePluginId,
  type NativePluginInstallState,
  type NativePluginRecord,
  type NativePluginWhereDescriptor,
} from '@shared/native-plugins'
import type { Platform } from '@shared/platform'
import { recallText } from '@shared/plugin-recalls'
import { describePermission } from '@shared/plugins'
import type { RemoteDesktopPermissionKind, RemoteDesktopQuality } from '@shared/remote-desktop'
import type { IslandStyle } from '@shared/settings'
import type { LiveNative } from './live-native'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_LIST_ITEMS = 250
const MAX_TITLE_CHARS = 160
const MAX_DESC_CHARS = 480
const MAX_NOTES_CHARS = 1200
const MAX_DETAIL_CHARS = 240
const MAX_ERROR_CHARS = 240
const PUSH_COALESCE_MS = 120

const OVERVIEW_KEYS = new Set(['action', 'refreshOwn'])
const DETAIL_KEYS = new Set(['action', 'pluginId'])
const REFRESH_OWN_KEYS = new Set(['action'])
const INSTALL_KEYS = new Set(['action', 'pluginId', 'confirmed', 'acceptRecall'])
const SET_ENABLED_KEYS = new Set(['action', 'pluginId', 'enabled', 'acceptRecall'])
const RESTART_KEYS = new Set(['action', 'pluginId'])
const CHECK_UPDATES_KEYS = new Set(['action', 'pluginId'])
const UPDATE_KEYS = new Set(['action', 'pluginId', 'forceDisconnect'])
const DEFER_UPDATE_KEYS = new Set(['action', 'pluginId', 'defer'])
const ROLLBACK_KEYS = new Set(['action', 'pluginId'])
const UNINSTALL_KEYS = new Set(['action', 'pluginId', 'confirmed'])
const UPDATE_SETTINGS_KEYS = new Set(['action', 'pluginId', 'updates', 'planLimits', 'islandStyle'])
const PROBE_PERMISSIONS_KEYS = new Set(['action', 'pluginId'])
const REQUEST_PERMISSION_KEYS = new Set(['action', 'pluginId', 'permission'])

export interface WireNativePluginPermissionItem {
  permission: string
  risk: 'normal' | 'caution' | 'high'
  isNetwork: boolean
}

export interface WireNativePluginPermissions {
  transport: 'stdio-json'
  tccPermissions: string[]
  notarized: boolean
  sha256Verified: boolean
  signingIdentity: string | null
  title: string
  description: string
  declared: WireNativePluginPermissionItem[]
}

export interface WireNativePluginWhereItem {
  id: string
  icon: NativePluginWhereDescriptor['icon']
  title: string
  description: string
  badge: NativePluginWhereDescriptor['badge']
}

export interface WireNativePluginProgress {
  stage: 'downloading' | 'verifying'
  receivedBytes: number
  totalBytes: number
  percent: number
}

export interface WireNativePluginRecall {
  id: string
  reason: string
  advice: string | null
  recalledAt: number
  stopped: boolean
}

export interface WireNativePlugin {
  id: string
  name: string
  title: string
  summary: string
  description: string
  publisher: string
  official: boolean
  category: string
  version: string
  license: string | null
  platformLabel: string
  compatible: boolean
  headless: boolean
  onDemand: boolean
  sharesScreen: boolean
  isDynamicIsland: boolean
  installState: NativePluginInstallState
  installProgress: WireNativePluginProgress | null
  installError: string | null
  installedVersion: string | null
  previousVersion: string | null
  latestVersion: string | null
  updateAvailable: boolean
  updateNotes: string | null
  checkingUpdate: boolean
  updateDeferred: boolean
  updateError: string | null
  updatedAt: number | null
  rolledBack: boolean
  lastCheckedAt: number | null
  activeSessionCount: number
  activeSessionLabel: string | null
  diskBytes: number | null
  sizeBytes: number
  sizeLabel: string
  enabled: boolean
  runState: 'off' | 'starting' | 'running' | 'failed'
  failureReason: NativePluginFailureReason | null
  runDetail: string | null
  permissions: WireNativePluginPermissions
  where: WireNativePluginWhereItem[]
  recall: WireNativePluginRecall | null
}

export interface WireAgentOwnPluginDetail {
  id: string
  name: string
  marketplace: string | null
  harness: 'claude-code' | 'codex'
  agentId: string
  agentName: string
  version: string | null
  scope: 'user' | 'project' | 'local'
  enabled: boolean
  projectLabel: string | null
}

export interface WireAgentOwnPluginError {
  agentId: string
  agentName: string
  message: string
}

export interface WireRemoteDesktopPermissions {
  supported: boolean
  screenRecording: boolean
  accessibility: boolean
  permissionsReady: boolean
}

export interface WireNativeExtSettings {
  islandStyle: IslandStyle
  updatesAlerts: boolean
  planLimitsAlerts: boolean
  remoteDesktopQuality: RemoteDesktopQuality
  remoteDesktopAutoLock: boolean
  remoteDesktopSmartModifiers: boolean
  remoteDesktopStopShortcut: string
  writable: {
    updatesAlerts: boolean
    planLimitsAlerts: boolean
    islandStyle: boolean
    remoteDesktop: boolean
  }
}

export interface WireNativeExtOverview {
  action: 'nativeext.overview'
  generatedAt: number
  localAvailable: boolean
  hostName: string
  platform: Platform
  arch: string
  nativePlugins: WireNativePlugin[]
  nativePluginsError: string | null
  ownPlugins: WireAgentOwnPluginDetail[]
  ownPluginErrors: WireAgentOwnPluginError[]
  ownPluginsError: string | null
  settings: WireNativeExtSettings | null
}

type ParsedRequest =
  | { action: 'nativeext.overview'; refreshOwn: boolean }
  | { action: 'nativeext.detail'; pluginId: NativePluginId }
  | { action: 'nativeext.refreshOwn' }
  | { action: 'nativeext.install'; pluginId: NativePluginId; acceptRecall?: string }
  | {
      action: 'nativeext.setEnabled'
      pluginId: NativePluginId
      enabled: boolean
      acceptRecall?: string
    }
  | { action: 'nativeext.restart'; pluginId: NativePluginId }
  | { action: 'nativeext.checkUpdates'; pluginId?: NativePluginId }
  | { action: 'nativeext.update'; pluginId: NativePluginId; forceDisconnect: boolean }
  | { action: 'nativeext.deferUpdate'; pluginId: NativePluginId; defer: boolean }
  | { action: 'nativeext.rollback'; pluginId: NativePluginId }
  | { action: 'nativeext.uninstall'; pluginId: NativePluginId }
  | {
      action: 'nativeext.updateSettings'
      pluginId: NativePluginId
      updates?: boolean
      planLimits?: boolean
      islandStyle?: IslandStyle
    }
  | { action: 'nativeext.probePermissions'; pluginId: NativePluginId }
  | {
      action: 'nativeext.requestPermission'
      pluginId: NativePluginId
      permission: RemoteDesktopPermissionKind
    }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasForbiddenChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
    .replace(/[a-z][a-z0-9+.-]*:\/\/\S+/gi, '[link]')
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '[redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > maxLen) {
    clean = clean.slice(0, maxLen - 1).trimEnd() + '…'
  }
  return clean
}

function safeTokenLabel(value: unknown, maxLen = 80): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > maxLen ||
    hasForbiddenChars(trimmed) ||
    trimmed.includes('://')
  ) {
    return null
  }
  return trimmed
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function localizedField(
  fallback: string,
  map: Record<string, string> | undefined,
  locale: string,
): string {
  if (!map) return fallback
  const short = locale.split('-')[0] ?? locale
  return map[locale] ?? map[short] ?? map.en ?? fallback
}

function toPlatform(raw: NodeJS.Platform | string): Platform {
  if (raw === 'darwin' || raw === 'win32' || raw === 'linux') return raw
  return 'linux'
}

function isRealAgent(agentId: unknown): agentId is string {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

function defaultAgentLabel(agentId: string, harness: 'claude-code' | 'codex'): string {
  if (harness === 'claude-code') return agentId === 'claude-code' ? 'Claude Code' : agentId
  return agentId === 'codex' ? 'Codex' : agentId
}

function parsePluginId(raw: unknown): NativePluginId {
  if (!isNativePluginId(raw)) {
    throw new PreviewError('invalid_request')
  }
  return raw
}

function parseOptionalRecallId(raw: unknown): string | undefined {
  if (raw === undefined) return undefined
  const label = safeTokenLabel(raw, 128)
  if (!label) throw new PreviewError('invalid_request')
  return label
}

/** Returns true when `data` is a request object targeting the `nativeext.*` namespace. */
export function isNativeExtAction(data: unknown): boolean {
  return (
    isRecord(data) &&
    Object.hasOwn(data, 'action') &&
    typeof data.action === 'string' &&
    data.action.startsWith('nativeext.')
  )
}

function projectNativePlugin(record: NativePluginRecord, locale: string): WireNativePlugin {
  const { manifest, permissions } = record
  const texts = nativePluginLocaleText(manifest, locale)
  const shortLocale = locale.split('-')[0] ?? locale
  const permLocale =
    permissions.locales?.[locale] ?? permissions.locales?.[shortLocale] ?? permissions.locales?.en

  const declared: WireNativePluginPermissionItem[] = []
  for (const perm of (manifest.permissions ?? []).slice(0, 32)) {
    if (typeof perm !== 'string') continue
    const desc = describePermission(perm)
    declared.push({
      permission: perm,
      risk: desc?.risk ?? 'normal',
      isNetwork: perm.startsWith('network:'),
    })
  }

  const where: WireNativePluginWhereItem[] = (Array.isArray(record.where) ? record.where : [])
    .slice(0, 16)
    .map((item) => ({
      id: safeTokenLabel(item.id, 64) ?? 'where',
      icon: item.icon,
      title: sanitizeText(localizedField(item.title, item.titles, locale), MAX_TITLE_CHARS),
      description: sanitizeText(
        localizedField(item.description, item.descriptions, locale),
        MAX_DESC_CHARS,
      ),
      badge: item.badge,
    }))

  const progress: WireNativePluginProgress | null = record.installProgress
    ? {
        stage: record.installProgress.stage === 'verifying' ? 'verifying' : 'downloading',
        receivedBytes: nonNegInt(record.installProgress.receivedBytes),
        totalBytes: nonNegInt(record.installProgress.totalBytes),
        percent: Math.max(0, Math.min(100, nonNegInt(record.installProgress.percent))),
      }
    : null

  const sizeBytes = nonNegInt(record.diskBytes ?? manifest.sizeBytes)
  const updateNotes = record.updateNotes
    ? sanitizeText(localizedField('', record.updateNotes, locale), MAX_NOTES_CHARS) || null
    : null

  const runState = record.runState.state
  const failureReason = record.runState.state === 'failed' ? record.runState.reason : null

  return {
    id: record.id,
    name: sanitizeText(manifest.name, MAX_TITLE_CHARS) || record.id,
    title: sanitizeText(texts.title, MAX_TITLE_CHARS) || manifest.name,
    summary: sanitizeText(texts.summary ?? texts.description, MAX_DESC_CHARS),
    description: sanitizeText(texts.description, MAX_NOTES_CHARS),
    publisher: manifest.official ? 'Kettu' : sanitizeText(manifest.publisher, 80) || 'Community',
    official: manifest.official === true,
    category: safeTokenLabel(manifest.category, 40) ?? 'desktop',
    version: safeTokenLabel(manifest.version, 48) ?? '',
    license: safeTokenLabel(manifest.license, 48),
    platformLabel: sanitizeText(record.platformLabel, 64),
    compatible: record.compatible === true,
    headless: manifest.headless === true,
    onDemand: record.id === PROTOCOL_BRIDGE_PLUGIN_ID,
    sharesScreen: sharesScreen(record),
    isDynamicIsland: record.id === DYNAMIC_ISLAND_PLUGIN_ID,
    installState: record.installState,
    installProgress: progress,
    installError: record.installError ? sanitizeText(record.installError, MAX_ERROR_CHARS) : null,
    installedVersion: safeTokenLabel(record.installedVersion, 48),
    previousVersion: safeTokenLabel(record.previousVersion, 48),
    latestVersion: safeTokenLabel(record.latestVersion, 48),
    updateAvailable: record.updateAvailable === true,
    updateNotes,
    checkingUpdate: record.checkingUpdate === true,
    updateDeferred: record.updateDeferred === true,
    updateError: record.updateError ? sanitizeText(record.updateError, MAX_ERROR_CHARS) : null,
    updatedAt: optTimestamp(record.updatedAt),
    rolledBack: record.rolledBack === true,
    lastCheckedAt: optTimestamp(record.lastCheckedAt),
    activeSessionCount: nonNegInt(record.activeSessionCount),
    activeSessionLabel: record.activeSessionLabel
      ? sanitizeText(record.activeSessionLabel, 80)
      : null,
    diskBytes: record.diskBytes !== null ? nonNegInt(record.diskBytes) : null,
    sizeBytes,
    sizeLabel: formatNativePluginBytes(sizeBytes),
    enabled: record.enabled === true,
    runState,
    failureReason,
    runDetail: record.runDetail ? sanitizeText(record.runDetail, MAX_DETAIL_CHARS) : null,
    permissions: {
      transport: 'stdio-json',
      tccPermissions: Array.isArray(permissions.tccPermissions)
        ? permissions.tccPermissions
            .slice(0, 12)
            .map((p) => sanitizeText(p, 64))
            .filter((p) => p.length > 0)
        : [],
      notarized: permissions.notarized === true,
      sha256Verified: permissions.sha256Verified === true,
      signingIdentity: permissions.signingIdentity
        ? sanitizeText(permissions.signingIdentity, 120)
        : null,
      title: sanitizeText(permLocale?.title ?? '', MAX_TITLE_CHARS),
      description: sanitizeText(permLocale?.description ?? permissions.summary, MAX_DESC_CHARS),
      declared,
    },
    where,
    recall: record.recall
      ? {
          id: safeTokenLabel(record.recall.id, 128) ?? 'recall',
          reason: sanitizeText(recallText(record.recall.reason, locale), MAX_DESC_CHARS),
          advice: record.recall.advice
            ? sanitizeText(recallText(record.recall.advice, locale), MAX_DESC_CHARS) || null
            : null,
          recalledAt: nonNegInt(record.recall.recalledAt),
          stopped: record.recall.stopped === true,
        }
      : null,
  }
}

function sanitizeProjectLabel(projectPath: unknown): string | null {
  if (typeof projectPath !== 'string') return null
  const trimmed = projectPath.trim().replace(/[\\/]+$/, '')
  if (!trimmed) return null
  const base = path.win32.basename(trimmed) || path.posix.basename(trimmed)
  return sanitizeText(base, 80) || null
}

function projectOwnPlugin(
  plugin: AgentOwnPlugin,
  agentNames: ReadonlyMap<string, string>,
): WireAgentOwnPluginDetail | null {
  if (!isRealAgent(plugin.agentId)) return null
  const id = safeTokenLabel(plugin.id, 160)
  if (!id) return null
  const harness = plugin.harness === 'codex' ? 'codex' : 'claude-code'
  const scope = plugin.scope === 'project' || plugin.scope === 'local' ? plugin.scope : 'user'
  const atIdx = id.indexOf('@')
  const name = atIdx > 0 ? id.slice(0, atIdx) : id
  const marketplace = atIdx > 0 && atIdx < id.length - 1 ? id.slice(atIdx + 1) : null
  const agentName = agentNames.get(plugin.agentId) ?? defaultAgentLabel(plugin.agentId, harness)
  return {
    id,
    name: sanitizeText(name, 100) || id,
    marketplace: marketplace ? sanitizeText(marketplace, 100) : null,
    harness,
    agentId: plugin.agentId,
    agentName: sanitizeText(agentName, 64) || plugin.agentId,
    version: safeTokenLabel(plugin.version, 48),
    scope,
    enabled: plugin.enabled === true,
    projectLabel: sanitizeProjectLabel(plugin.projectPath),
  }
}

export class MarketNativeExtensions {
  private closed = false
  private unsubscribeNative: (() => void) | null = null
  private lastPushAt = 0

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
    private readonly native?: LiveNative,
  ) {
    if (this.native) {
      this.unsubscribeNative = this.native.subscribeNativePlugins((snapshot) => {
        if (this.closed) return
        const now = Date.now()
        // Always emit immediately when progress is absent or reaches 100%; coalesce mid-stream ticks.
        if (
          snapshot.progress &&
          snapshot.progress.percent < 100 &&
          now - this.lastPushAt < PUSH_COALESCE_MS
        ) {
          return
        }
        this.lastPushAt = now
        const locale = this.ctx.locale()
        const nativePlugins = snapshot.plugins
          .slice(0, MAX_LIST_ITEMS)
          .map((item) => projectNativePlugin(item, locale))
        this.ctx.emit(0, {
          event: 'nativeext.changed',
          nativePlugins,
          progress: snapshot.progress
            ? {
                id: snapshot.progress.id,
                stage: snapshot.progress.stage === 'verifying' ? 'verifying' : 'downloading',
                receivedBytes: nonNegInt(snapshot.progress.receivedBytes),
                totalBytes: nonNegInt(snapshot.progress.totalBytes),
                percent: Math.max(0, Math.min(100, nonNegInt(snapshot.progress.percent))),
              }
            : null,
        })
      })
    }
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    switch (data.action) {
      case 'nativeext.overview': {
        checkAllowedKeys(data, OVERVIEW_KEYS)
        if (data.refreshOwn !== undefined && typeof data.refreshOwn !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action: 'nativeext.overview', refreshOwn: data.refreshOwn === true }
      }
      case 'nativeext.detail': {
        checkAllowedKeys(data, DETAIL_KEYS)
        return { action: 'nativeext.detail', pluginId: parsePluginId(data.pluginId) }
      }
      case 'nativeext.refreshOwn': {
        checkAllowedKeys(data, REFRESH_OWN_KEYS)
        return { action: 'nativeext.refreshOwn' }
      }
      case 'nativeext.install': {
        checkAllowedKeys(data, INSTALL_KEYS)
        if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        const acceptRecall = parseOptionalRecallId(data.acceptRecall)
        return {
          action: 'nativeext.install',
          pluginId: parsePluginId(data.pluginId),
          ...(acceptRecall ? { acceptRecall } : {}),
        }
      }
      case 'nativeext.setEnabled': {
        checkAllowedKeys(data, SET_ENABLED_KEYS)
        if (typeof data.enabled !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const acceptRecall = parseOptionalRecallId(data.acceptRecall)
        return {
          action: 'nativeext.setEnabled',
          pluginId: parsePluginId(data.pluginId),
          enabled: data.enabled,
          ...(acceptRecall ? { acceptRecall } : {}),
        }
      }
      case 'nativeext.restart': {
        checkAllowedKeys(data, RESTART_KEYS)
        return { action: 'nativeext.restart', pluginId: parsePluginId(data.pluginId) }
      }
      case 'nativeext.checkUpdates': {
        checkAllowedKeys(data, CHECK_UPDATES_KEYS)
        const pluginId = data.pluginId === undefined ? undefined : parsePluginId(data.pluginId)
        return { action: 'nativeext.checkUpdates', ...(pluginId ? { pluginId } : {}) }
      }
      case 'nativeext.update': {
        checkAllowedKeys(data, UPDATE_KEYS)
        if (data.forceDisconnect !== undefined && typeof data.forceDisconnect !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'nativeext.update',
          pluginId: parsePluginId(data.pluginId),
          forceDisconnect: data.forceDisconnect === true,
        }
      }
      case 'nativeext.deferUpdate': {
        checkAllowedKeys(data, DEFER_UPDATE_KEYS)
        if (typeof data.defer !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'nativeext.deferUpdate',
          pluginId: parsePluginId(data.pluginId),
          defer: data.defer,
        }
      }
      case 'nativeext.rollback': {
        checkAllowedKeys(data, ROLLBACK_KEYS)
        return { action: 'nativeext.rollback', pluginId: parsePluginId(data.pluginId) }
      }
      case 'nativeext.uninstall': {
        checkAllowedKeys(data, UNINSTALL_KEYS)
        if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'nativeext.uninstall', pluginId: parsePluginId(data.pluginId) }
      }
      case 'nativeext.updateSettings': {
        checkAllowedKeys(data, UPDATE_SETTINGS_KEYS)
        const pluginId = parsePluginId(data.pluginId)
        if (pluginId !== DYNAMIC_ISLAND_PLUGIN_ID) {
          throw new PreviewError('operation_restricted')
        }
        const hasUpdates = Object.hasOwn(data, 'updates')
        const hasPlanLimits = Object.hasOwn(data, 'planLimits')
        const hasIslandStyle = Object.hasOwn(data, 'islandStyle')
        if (!hasUpdates && !hasPlanLimits && !hasIslandStyle) {
          throw new PreviewError('invalid_request')
        }
        if (hasUpdates && typeof data.updates !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (hasPlanLimits && typeof data.planLimits !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (
          hasIslandStyle &&
          data.islandStyle !== 'auto' &&
          data.islandStyle !== 'notch' &&
          data.islandStyle !== 'pill'
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'nativeext.updateSettings',
          pluginId,
          ...(hasUpdates ? { updates: data.updates as boolean } : {}),
          ...(hasPlanLimits ? { planLimits: data.planLimits as boolean } : {}),
          ...(hasIslandStyle ? { islandStyle: data.islandStyle as IslandStyle } : {}),
        }
      }
      case 'nativeext.probePermissions': {
        checkAllowedKeys(data, PROBE_PERMISSIONS_KEYS)
        const pluginId = parsePluginId(data.pluginId)
        if (pluginId !== REMOTE_DESKTOP_PLUGIN_ID) {
          throw new PreviewError('operation_restricted')
        }
        return { action: 'nativeext.probePermissions', pluginId }
      }
      case 'nativeext.requestPermission': {
        checkAllowedKeys(data, REQUEST_PERMISSION_KEYS)
        const pluginId = parsePluginId(data.pluginId)
        if (pluginId !== REMOTE_DESKTOP_PLUGIN_ID) {
          throw new PreviewError('operation_restricted')
        }
        if (data.permission !== 'screenRecording' && data.permission !== 'accessibility') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'nativeext.requestPermission',
          pluginId,
          permission: data.permission,
        }
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }

  private requireNative(): LiveNative {
    if (!this.native) {
      throw new PreviewError('operation_restricted')
    }
    return this.native
  }

  private projectSettings(platform: Platform): WireNativeExtSettings | null {
    if (!this.settings) return null
    try {
      const snap = this.settings.snapshot()
      const canWriteNotifications = typeof this.settings.applyExternalPatch === 'function'
      return {
        islandStyle: snap.notifications.islandStyle,
        updatesAlerts: snap.notifications.updates === true,
        planLimitsAlerts: snap.notifications.planLimits === true,
        remoteDesktopQuality: snap.remoteDesktop.defaultQuality,
        remoteDesktopAutoLock: snap.remoteDesktop.autoLockOnDisconnect === true,
        remoteDesktopSmartModifiers: snap.remoteDesktop.smartModifierMap !== false,
        remoteDesktopStopShortcut:
          sanitizeText(snap.computerUse.stopShortcut, 48) || defaultStopShortcut(platform),
        writable: {
          updatesAlerts: canWriteNotifications,
          planLimitsAlerts: canWriteNotifications,
          islandStyle: canWriteNotifications,
          remoteDesktop: false,
        },
      }
    } catch {
      return null
    }
  }

  private async readAgentNames(): Promise<Map<string, string>> {
    const names = new Map<string, string>()
    try {
      const list = await this.ctx.port.request('agents.list', undefined)
      if (Array.isArray(list)) {
        for (const agent of list) {
          if (agent && typeof agent.id === 'string' && typeof agent.name === 'string') {
            names.set(agent.id, agent.name)
          }
        }
      }
    } catch {
      // Agent display names are optional; fall back to harness names.
    }
    return names
  }

  private async readOwnPlugins(refresh: boolean): Promise<{
    ownPlugins: WireAgentOwnPluginDetail[]
    ownPluginErrors: WireAgentOwnPluginError[]
  }> {
    const [res, agentNames] = await Promise.all([
      this.ctx.port.request('market.ownPlugins', refresh ? { refresh: true } : {}),
      this.readAgentNames(),
    ])
    const ownPlugins = (Array.isArray(res?.plugins) ? res.plugins : [])
      .slice(0, MAX_LIST_ITEMS)
      .map((item) => projectOwnPlugin(item, agentNames))
      .filter((item): item is WireAgentOwnPluginDetail => item !== null)
    const ownPluginErrors: WireAgentOwnPluginError[] = (
      Array.isArray(res?.errors) ? res.errors : []
    )
      .slice(0, 32)
      .filter((entry) => entry && isRealAgent(entry.agentId))
      .map((entry) => {
        const harness = harnessOf(entry.agentId) === 'codex' ? 'codex' : 'claude-code'
        return {
          agentId: entry.agentId,
          agentName: sanitizeText(
            agentNames.get(entry.agentId) ?? defaultAgentLabel(entry.agentId, harness),
            64,
          ),
          message: sanitizeText(entry.message, MAX_ERROR_CHARS) || 'request_failed',
        }
      })
    return { ownPlugins, ownPluginErrors }
  }

  private async loadOverview(refreshOwn: boolean): Promise<WireNativeExtOverview> {
    const locale = this.ctx.locale()
    const info = this.native?.nativeHostInfo()
    const platform = toPlatform(info?.platform ?? process.platform)
    const arch = info?.arch ?? process.arch
    const hostName = sanitizeText(info?.hostName ?? 'This computer', 80) || 'This computer'

    const [nativeRes, ownRes] = await Promise.allSettled([
      this.native ? this.native.listNativePlugins() : Promise.resolve<NativePluginRecord[]>([]),
      this.readOwnPlugins(refreshOwn),
    ])

    let nativePlugins: WireNativePlugin[] = []
    let nativePluginsError: string | null = null
    if (nativeRes.status === 'fulfilled') {
      nativePlugins = nativeRes.value
        .slice(0, MAX_LIST_ITEMS)
        .map((item) => projectNativePlugin(item, locale))
    } else {
      nativePluginsError = toSafeErrorCode(nativeRes.reason, 'request_failed')
    }

    let ownPlugins: WireAgentOwnPluginDetail[] = []
    let ownPluginErrors: WireAgentOwnPluginError[] = []
    let ownPluginsError: string | null = null
    if (ownRes.status === 'fulfilled') {
      ownPlugins = ownRes.value.ownPlugins
      ownPluginErrors = ownRes.value.ownPluginErrors
    } else {
      ownPluginsError = toSafeErrorCode(ownRes.reason, 'request_failed')
    }

    return {
      action: 'nativeext.overview',
      generatedAt: Date.now(),
      localAvailable: Boolean(this.native),
      hostName,
      platform,
      arch,
      nativePlugins,
      nativePluginsError,
      ownPlugins,
      ownPluginErrors,
      ownPluginsError,
      settings: this.projectSettings(platform),
    }
  }

  private async loadDetail(pluginId: NativePluginId) {
    const native = this.requireNative()
    const locale = this.ctx.locale()
    const info = native.nativeHostInfo()
    const platform = toPlatform(info.platform)
    const raw = await native.getNativePlugin(pluginId)
    if (!raw) {
      return {
        action: 'nativeext.detail' as const,
        pluginId,
        missing: true,
        plugin: null,
        remoteDesktopPermissions: null,
        settings: this.projectSettings(platform),
      }
    }
    const plugin = projectNativePlugin(raw, locale)
    const remoteDesktopPermissions =
      pluginId === REMOTE_DESKTOP_PLUGIN_ID && raw.installState === 'installed'
        ? await native.probeRemoteDesktopPermissions().catch(() => null)
        : null
    return {
      action: 'nativeext.detail' as const,
      pluginId,
      missing: false,
      plugin,
      remoteDesktopPermissions,
      settings: this.projectSettings(platform),
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const req = this.parseRequest(data)
    const locale = this.ctx.locale()
    try {
      switch (req.action) {
        case 'nativeext.overview':
          return await this.loadOverview(req.refreshOwn)
        case 'nativeext.detail':
          return await this.loadDetail(req.pluginId)
        case 'nativeext.refreshOwn': {
          const own = await this.readOwnPlugins(true)
          return {
            action: 'nativeext.refreshOwn',
            ownPlugins: own.ownPlugins,
            ownPluginErrors: own.ownPluginErrors,
          }
        }
        case 'nativeext.install': {
          const native = this.requireNative()
          const installed = await native.installNativePlugin(
            req.pluginId,
            undefined,
            req.acceptRecall,
          )
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.install',
            plugin: projectNativePlugin(installed, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.setEnabled': {
          const native = this.requireNative()
          const updated = await native.setNativePluginEnabled(
            req.pluginId,
            req.enabled,
            req.acceptRecall,
          )
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.setEnabled',
            plugin: projectNativePlugin(updated, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.restart': {
          const native = this.requireNative()
          const restarted = await native.restartNativePlugin(req.pluginId)
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.restart',
            plugin: projectNativePlugin(restarted, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.checkUpdates': {
          const native = this.requireNative()
          const list = await native.checkNativePluginUpdates(req.pluginId)
          const projected = list.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale))
          const plugin = req.pluginId
            ? (projected.find((item) => item.id === req.pluginId) ?? null)
            : null
          return {
            action: 'nativeext.checkUpdates',
            pluginId: req.pluginId ?? null,
            plugin,
            nativePlugins: projected,
          }
        }
        case 'nativeext.update': {
          const native = this.requireNative()
          const current = await native.getNativePlugin(req.pluginId)
          if (!current || current.installState !== 'installed') {
            throw new PreviewError('not_found')
          }
          if ((current.activeSessionCount ?? 0) > 0 && !req.forceDisconnect) {
            const all = await native.listNativePlugins()
            return {
              action: 'nativeext.update',
              needsSessionGuard: true,
              plugin: projectNativePlugin(current, locale),
              nativePlugins: all
                .slice(0, MAX_LIST_ITEMS)
                .map((p) => projectNativePlugin(p, locale)),
            }
          }
          const updated = await native.updateNativePlugin(req.pluginId)
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.update',
            needsSessionGuard: false,
            plugin: projectNativePlugin(updated, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.deferUpdate': {
          const native = this.requireNative()
          const updated = await native.deferNativePluginUpdate(req.pluginId, req.defer)
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.deferUpdate',
            plugin: projectNativePlugin(updated, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.rollback': {
          const native = this.requireNative()
          const rolled = await native.rollbackNativePlugin(req.pluginId)
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.rollback',
            plugin: projectNativePlugin(rolled, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.uninstall': {
          const native = this.requireNative()
          const removed = await native.uninstallNativePlugin(req.pluginId)
          const all = await native.listNativePlugins()
          return {
            action: 'nativeext.uninstall',
            pluginId: req.pluginId,
            plugin: projectNativePlugin(removed, locale),
            nativePlugins: all.slice(0, MAX_LIST_ITEMS).map((p) => projectNativePlugin(p, locale)),
          }
        }
        case 'nativeext.updateSettings': {
          const native = this.requireNative()
          if (!this.settings) throw new PreviewError('operation_restricted')
          const current = await native.getNativePlugin(req.pluginId)
          if (!current || current.installState !== 'installed') {
            throw new PreviewError('not_found')
          }
          const notificationsPatch: {
            updates?: boolean
            planLimits?: boolean
            islandStyle?: IslandStyle
          } = {}
          if (req.updates !== undefined) notificationsPatch.updates = req.updates
          if (req.planLimits !== undefined) notificationsPatch.planLimits = req.planLimits
          if (req.islandStyle !== undefined) notificationsPatch.islandStyle = req.islandStyle
          await this.settings.applyExternalPatch({ notifications: notificationsPatch })
          native.notifyIslandSettingsChanged()
          const platform = toPlatform(native.nativeHostInfo().platform)
          return {
            action: 'nativeext.updateSettings',
            pluginId: req.pluginId,
            settings: this.projectSettings(platform),
          }
        }
        case 'nativeext.probePermissions': {
          const native = this.requireNative()
          const permissions = await native.probeRemoteDesktopPermissions()
          return {
            action: 'nativeext.probePermissions',
            pluginId: req.pluginId,
            remoteDesktopPermissions: permissions,
          }
        }
        case 'nativeext.requestPermission': {
          const native = this.requireNative()
          const permissions = await native.requestRemoteDesktopPermission(req.permission)
          return {
            action: 'nativeext.requestPermission',
            pluginId: req.pluginId,
            remoteDesktopPermissions: permissions,
          }
        }
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  /** Host events pass-through hook (reserved for future host notifications). */
  receive(event: HostEvent): void {
    // Tier 3 native plugin changes flow directly through LiveNative's subscription;
    // agent-owned plugins (`market.ownPlugins`) are refreshed on demand.
    void event
  }

  /** Unsubscribes from LiveNative notifications and rejects further requests. */
  async close(): Promise<void> {
    this.closed = true
    this.unsubscribeNative?.()
    this.unsubscribeNative = null
  }
}
