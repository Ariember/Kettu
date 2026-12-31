// E2EE preference sync for GPUI desktop. Reuses src/host-services/sync
// (ConfigSyncManager, SafeStorageSyncKeyStore, provider, crypto) under strict
// locked-profile containment, non-plaintext key storage, and a narrow safe
// bidirectional whitelist of ordinary general/appearance/thread/notifications preferences.
import { createHash, randomBytes } from 'node:crypto'
import { hostname } from 'node:os'
import { comparisonRequest, type CompareResponse } from './live-sync-comparison'
import { lstat, readdir, rm } from 'node:fs/promises'
import { isAbsolute, join } from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { isHarnessId } from '@shared/agents'
import { DEFAULT_BOT_LIMITS } from '@shared/bots'
import {
  isConfigSyncDomain,
  SYNC_MAX_BACKUPS,
  type ConfigSyncBotTakeoverFallback,
  type ConfigSyncDomain,
  type SyncRemoteItemMeta,
  type SyncStorageBackend,
} from '@shared/config-sync'
import type { SettingsFile } from '@shared/settings'
import { USER_COMMANDS_DIR } from '../../../src/agent-host/commands/service'
import { isInside } from '../../../src/agent-host/paths'
import { USER_ROLES_DIR } from '../../../src/agent-host/roles/service'
import { privateFolder } from '../../../src/daemon/key'
import { readJsonFile } from '../../../src/host-services/json-file'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
import {
  AutoSync,
  type AutoSyncEnvironment,
  type AutoSyncOutcome,
} from '../../../src/host-services/sync/auto-sync'
import { SyncBackendError } from '../../../src/host-services/sync/cloud-backend'
import {
  decodeRecoveryCode,
  decryptSyncJson,
  encodeRecoveryCode,
  SafeStorageSyncKeyStore,
  SYNC_MASTER_KEY_BYTES,
  SyncCryptoError,
  type SyncKeyStore,
} from '../../../src/host-services/sync/crypto'
import {
  ConfigSyncManager,
  type LocalSyncAdapter,
  type SyncApplyBatch,
  type SyncApplyResult,
} from '../../../src/host-services/sync/manager'
import { SyncBackupStore } from '../../../src/host-services/sync/merge'
import {
  applyPortableSettings,
  exportPortableWorkspace,
  PORTABLE_SETTINGS_KEYS,
  type ExportedSyncItems,
  type LocalBotOwnerIdentity,
  type LocalSyncInput,
} from '../../../src/host-services/sync/provider'
import { splitSetting } from '../../../src/host-services/sync/split-settings'
import {
  parseBotTakeoverFallback,
  parseTakeoverBotId,
} from '../../../src/host-services/sync/validation'
import {
  CLIENT_PREFS_ID,
  CLIENT_PREFS_WIRE_ID,
  clientFields,
  reviewClientConflict,
  reviewedClientPrefs,
  supportsThemePreference,
  type ThemeAvailability,
  type ClientConflict,
  type PendingClientReview,
} from './live-client-prefs'
import { liveIdentityCipher } from './live-identity-cipher'
import type { LiveSettings } from './live-settings'
import {
  configuredExtras,
  defaultSyncPreferences,
  parseBackupIndex,
  parseSyncExtras,
  parseSyncPreferences,
  SYNC_EXTRAS,
  type SyncExtra,
  type SyncPreferences,
} from './live-sync-options'
import { readSyncPreferences, saveSyncPreferences } from './live-sync-preferences'
import { VaultReset, type ResetScope } from './live-sync-reset'
import {
  parseStarter,
  freshPreferences,
  sameEmptyVault,
  type FreshVault,
  type Starter,
} from './live-sync-start'
import type { LiveSyncRelay } from './live-sync-relay'
import {
  parseHandoffChoice,
  type HandoffChoice,
  type HandoffPeer,
  type WireHandoff,
} from './live-sync-handoff'
import { PreviewError } from './protocol'
import {
  collectionDomains,
  collections,
  optionalChoices,
  type CollectionChoices,
} from './live-sync-domains'
import {
  WorkspaceReview,
  parseReviewRequest,
  type ReviewRequest,
  type WorkspaceSummary,
} from './live-sync-review'
import { restoreChanges, type WorkspaceSync } from './live-sync-workspace'

export type WireSyncAction =
  | 'syncStatus'
  | 'syncCreate'
  | 'syncEnableFresh'
  | 'syncCopy'
  | 'syncRestore'
  | 'syncNow'
  | 'syncRollback'
  | 'syncConfigure'
  | 'syncHandoff'
  | 'syncReview'
  | 'syncResetReview'
  | 'syncResetVault'

export type WireSyncState =
  'cloud-off' | 'signed-out' | 'unavailable' | 'no-key' | 'ready' | 'error'

export type WireSyncProblem =
  | 'network'
  | 'storage'
  | 'account'
  | 'key'
  | 'vault-not-empty'
  | 'generation'
  | 'conflict'
  | 'clipboard'
  | 'sync'
  | 'permissions'
  | 'review'
  | 'reset-cancelled'
  | 'reset-local'
  | 'reset-unknown'

export interface WireSyncSnapshot {
  action: 'sync'
  revision: number
  state: WireSyncState
  hasKey: boolean
  lastSyncAt?: number
  pulled?: number
  pushed?: number
  backupCount?: number
  backups?: { createdAt: number; sizeBytes: number }[]
  usedBytes?: number
  quotaBytes?: number
  problem?: WireSyncProblem
  copied?: boolean
  freshThemes?: boolean
  resetReview?: true
  resetCompleted?: true
  statistics?: { objects: number; domains: number }
  rolledBack?: boolean
  clientConflict?: ClientConflict
  preferences?: SyncPreferences
  relayAvailable?: boolean
  relayFailed?: boolean
  handoff?: WireHandoff
  handoffPeers?: string[]
  workspace?: WorkspaceSummary
}

export interface TakeoverBotRequest {
  action: 'takeoverBot'
  botId: string
  fallback?: ConfigSyncBotTakeoverFallback
}

export interface WireTakeoverBotResult {
  action: 'takeoverBot'
  botId: string
  source: 'backup' | 'fallback'
  synced: boolean
  sync?: WireSyncSnapshot
}

export interface ConfigSyncDesktopResume {
  revision: number
  cloud?: boolean
  accountHash?: string | null
  backupCount?: number
}

export interface LiveConfigSyncDeps {
  profile: string
  cloud(): boolean
  accountId(): string | null
  deviceId(): Promise<string>
  hostId?(): Promise<string | null> | string | null
  hostName?(): string | null
  settings: {
    snapshot: LiveSettings['snapshot']
    applyExternalPatch(
      rawPatch: unknown,
      options?: { fromSync?: boolean },
    ): Promise<Record<string, unknown>>
  }
  ready(): Promise<void>
  backend(deviceId: string, accountId: string, signal: AbortSignal): SyncStorageBackend
  copyRecoveryCode(code: string, signal: AbortSignal): Promise<void>
  relay?: LiveSyncRelay
  initialRelayPush?(): boolean
  workspace?: WorkspaceSync
  publish?(snapshot: WireSyncSnapshot): void
  autoSync?: AutoSyncEnvironment & { folders?: readonly string[] }
  warn?(message: string): void
  cipher?: IdentityCipher
  now?: () => number
}

type SyncSection = 'general' | 'appearance' | 'thread' | 'notifications' | 'usage' | 'terminal'

// Strict bidirectional whitelist of ordinary GPUI preferences. Excludes cloud
// toggles, security/permission controls (confirmLinks, webLinkPreviews,
// strictPermissions), session restore (restoreLastSession, autoResumeAfterUpdate),
// auto-limit/account switches, free-form custom text (sessionTitleConstraints,
// fonts, thisComputerName), terminal, git, proxies, shortcuts, usage and paths.
export const SAFE_SYNC_SETTINGS_KEYS = [
  'general.language',
  'general.defaultAgent',
  'general.sendKey',
  'general.runningSend',
  'general.newSessionList',
  'general.confirmQuitWhileRunning',
  'general.background',
  'general.minimizeOnClose',
  'general.sessionTitles',
  'general.promptSuggestions',
  'general.replyCards',
  'general.localizeUpstreamTitles',
  'general.autoArchiveFinishedSessions',
  'appearance.theme',
  'appearance.textSize',
  'appearance.codeSize',
  'appearance.conversationWidth',
  'appearance.codeBlockWrap',
  'appearance.codeBlockExpand',
  'appearance.zoom',
  'appearance.sidebarHover',
  'appearance.sidebarAutoFollow',
  'appearance.closeSidePanelWithLastTab',
  'appearance.sidebarHidden',
  'appearance.effortGlow',
  'appearance.effortStyle',
  'appearance.effortTranslated',
  'appearance.modelLine',
  'appearance.newSessionGlow',
  'appearance.reduceMotion',
  'thread.restorePromptOnCancel',
  'thread.restoreAttachmentsOnCancel',
  'thread.guidedQuestions',
  'thread.autoExpandTools',
  'thread.autoExpandDepth',
  'thread.autoCollapseAfterTurn',
  'thread.outlineSummaries',
  'thread.promptCacheExpiryNotice',
  'thread.promptCacheDropNotice',
  'thread.autoHideFloatingBoard',
  'thread.thoughtExpand',
  'notifications.permission',
  'notifications.turnEnded',
  'notifications.error',
  'notifications.routines',
  'notifications.subSessions',
  'notifications.botWork',
  'notifications.updates',
  'notifications.planLimits',
  'notifications.sound',
  'notifications.soundTiming',
  'notifications.toastDuration',
  'notifications.sounds',
  'notifications.badge',
] as const

export type SafeSyncSettingKey = (typeof SAFE_SYNC_SETTINGS_KEYS)[number]

const PORTABLE_SETTINGS_KEY_SET: ReadonlySet<string> = new Set(PORTABLE_SETTINGS_KEYS)
interface SyncSelection {
  desktop: boolean
  fields: ReadonlyMap<string, { section: SyncSection; field: string }>
  client: boolean
  decision?: 'local' | 'remote'
  collections?: CollectionChoices
  useThemePreferences?: boolean
  themeAvailability?: ThemeAvailability
  review?: WorkspaceReview
  response?: ReviewRequest
}

function selectedKeys(extras: readonly SyncExtra[], preferences?: SyncPreferences): SyncSelection {
  const work = extras.includes('collections')
  if (work && !preferences?.collections) throw new PreviewError('operation_restricted')
  const useThemePreferences =
    !!preferences?.collections?.themes &&
    (work || extras.includes('clientLocal') || extras.includes('clientRemote'))
  const selected = new Map<string, { section: SyncSection; field: string }>()
  for (const dotted of [
    ...SAFE_SYNC_SETTINGS_KEYS,
    ...(useThemePreferences ? ['appearance.colorTheme', 'appearance.themeMix'] : []),
    ...extras.flatMap((name) => SYNC_EXTRAS[name]),
  ]) {
    if (!PORTABLE_SETTINGS_KEY_SET.has(dotted)) {
      throw new Error(`Safe sync setting key is not in PORTABLE_SETTINGS_KEYS: ${dotted}`)
    }
    const dot = dotted.indexOf('.')
    selected.set(dotted, {
      section: dotted.slice(0, dot) as SyncSection,
      field: dotted.slice(dot + 1),
    })
  }
  return {
    desktop: !extras.includes('clientOnly') && !extras.includes('collectionsOnly'),
    ...(work ? { collections: preferences?.collections } : {}),
    useThemePreferences,
    fields: selected,
    client: extras.includes('clientPrefs'),
    ...(extras.includes('clientLocal')
      ? { decision: 'local' as const }
      : extras.includes('clientRemote')
        ? { decision: 'remote' as const }
        : {}),
  }
}

const DEFAULT_SELECTION = selectedKeys([])

const STATUS_KEYS: ReadonlySet<string> = new Set(['action'])
const MUTATION_KEYS: ReadonlySet<string> = new Set(['action', 'confirmed', 'revision'])
const PREFERENCE_KEYS = new Set([...MUTATION_KEYS, 'preferences'])
const REVIEW_KEYS = new Set([...MUTATION_KEYS, 'choice', 'index'])
const SYNC_KEYS = new Set([...MUTATION_KEYS, 'extras'])
const ROLLBACK_KEYS = new Set([...SYNC_KEYS, 'backup'])
const RESTORE_KEYS: ReadonlySet<string> = new Set([
  'action',
  'confirmed',
  'revision',
  'recoveryCode',
])

const MAX_RECOVERY_CODE_CHARS = 512
const MAX_KEY_FILE_CHARS = 4096
const KEY_FILE_VERSION = 1
const STATE_FILE_VERSION = 1
const BACKUP_INDEX_VERSION = 1
const MAX_VERIFY_CANDIDATES = 5
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/
const ACCOUNT_DIR_HASH_RE = /^[0-9a-f]{32}$/

interface DesktopSyncResumeState {
  revision: number
  cloud: boolean
  accountHash: string | null
  backupCount?: number
}

export function parseConfigSyncDesktopResume(raw: unknown): ConfigSyncDesktopResume {
  if (!isPlainObject(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (key !== 'revision' && key !== 'cloud' && key !== 'accountHash' && key !== 'backupCount') {
      throw new PreviewError('invalid_request')
    }
  }
  if (
    !Object.hasOwn(raw, 'revision') ||
    typeof raw.revision !== 'number' ||
    !Number.isSafeInteger(raw.revision) ||
    raw.revision < 1
  ) {
    throw new PreviewError('invalid_request')
  }
  const revision = raw.revision
  const hasCloud = Object.hasOwn(raw, 'cloud') && raw.cloud !== undefined
  const hasAccountHash = Object.hasOwn(raw, 'accountHash') && raw.accountHash !== undefined
  const hasBackupCount = Object.hasOwn(raw, 'backupCount') && raw.backupCount !== undefined
  if (!hasCloud) {
    if (hasAccountHash || hasBackupCount) throw new PreviewError('invalid_request')
    return { revision }
  }
  if (typeof raw.cloud !== 'boolean') throw new PreviewError('invalid_request')
  let accountHash: string | null = null
  if (hasAccountHash && raw.accountHash !== null) {
    if (
      typeof raw.accountHash !== 'string' ||
      !ACCOUNT_DIR_HASH_RE.test(raw.accountHash) ||
      !raw.cloud
    ) {
      throw new PreviewError('invalid_request')
    }
    accountHash = raw.accountHash
  }
  let backupCount: number | undefined
  if (hasBackupCount) {
    if (
      !raw.cloud ||
      accountHash === null ||
      typeof raw.backupCount !== 'number' ||
      !Number.isSafeInteger(raw.backupCount) ||
      raw.backupCount < 0 ||
      raw.backupCount > SYNC_MAX_BACKUPS
    ) {
      throw new PreviewError('invalid_request')
    }
    backupCount = raw.backupCount
  }
  return {
    revision,
    cloud: raw.cloud,
    accountHash,
    ...(backupCount !== undefined ? { backupCount } : {}),
  }
}

type ParsedRequest =
  | { action: 'syncStatus' }
  | { action: 'syncHandoff'; revision: number; choice: HandoffChoice; index: number }
  | { action: 'syncReview'; revision: number; response: ReviewRequest }
  | { action: 'syncConfigure'; revision: number; preferences: SyncPreferences }
  | { action: 'syncResetReview' | 'syncResetVault'; revision: number }
  | { action: 'syncCreate'; revision: number }
  | { action: 'syncEnableFresh'; revision: number; starter: Starter }
  | { action: 'syncCopy'; revision: number }
  | { action: 'syncRestore'; revision: number; recoveryCode: string }
  | { action: 'syncNow'; revision: number; extras: SyncExtra[] }
  | { action: 'syncRollback'; revision: number; extras: SyncExtra[]; backup: number }

class InternalSyncError extends Error {
  constructor(
    readonly problem: WireSyncProblem,
    message = problem,
  ) {
    super(message)
    this.name = 'InternalSyncError'
  }
}

class SyncCancelledError extends Error {
  constructor() {
    super('cancelled')
    this.name = 'SyncCancelledError'
  }
}

class CipherUnavailableError extends Error {
  constructor() {
    super('unavailable')
    this.name = 'CipherUnavailableError'
  }
}

interface StoredKeyRecord {
  version: 1
  masterKey: string
  encrypted: true
  plainText: false
}

type KeyInspection =
  | { kind: 'missing' }
  | { kind: 'present'; masterKey: Uint8Array }
  | { kind: 'corrupt'; problem: 'storage' | 'key' }

interface BackupSummary {
  id: string
  createdAt: number
  sizeBytes: number
}

interface LocalMetaInspection {
  backups: BackupSummary[]
  usedBytes?: number
  quotaBytes?: number
  kind: 'ok'
  lastSyncAt?: number
}

interface LocalMetaCorrupt {
  kind: 'corrupt'
  problem: 'storage' | 'permissions'
}

interface RunTelemetry {
  cancelled: boolean
  applyError: unknown
  storageError: unknown
  backendFailure: WireSyncProblem | null
  unresolvedPutFailures: Map<string, WireSyncProblem>
  deferred?: number
}

interface ActiveOperation {
  generation: number
  accountId: string | null
  abort: AbortController
  manager?: ConfigSyncManager
  fresh?: FreshVault
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseMutationFields(data: Record<string, unknown>): number {
  if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
    throw new PreviewError('invalid_request')
  }
  if (!Object.hasOwn(data, 'revision')) {
    throw new PreviewError('invalid_request')
  }
  const revision = data.revision
  if (typeof revision !== 'number' || !Number.isSafeInteger(revision) || revision < 1) {
    throw new PreviewError('invalid_request')
  }
  return revision
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isPlainObject(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'syncStatus':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'syncStatus' }
    case 'syncHandoff':
      checkAllowedKeys(data, new Set(['action', 'choice', 'index', 'confirmed', 'revision']))
      return {
        action: 'syncHandoff',
        revision: parseMutationFields(data),
        ...parseHandoffChoice(data),
      }
    case 'syncReview':
      checkAllowedKeys(data, REVIEW_KEYS)
      return {
        action: 'syncReview',
        revision: parseMutationFields(data),
        response: parseReviewRequest(data),
      }
    case 'syncEnableFresh':
      checkAllowedKeys(data, new Set([...MUTATION_KEYS, 'starter']))
      return {
        action: data.action,
        revision: parseMutationFields(data),
        starter: parseStarter(data.starter),
      }
    case 'syncConfigure':
      checkAllowedKeys(data, PREFERENCE_KEYS)
      return {
        action: 'syncConfigure',
        revision: parseMutationFields(data),
        preferences: parseSyncPreferences(data.preferences),
      }
    case 'syncNow':
    case 'syncRollback': {
      checkAllowedKeys(data, data.action === 'syncNow' ? SYNC_KEYS : ROLLBACK_KEYS)
      const revision = parseMutationFields(data)
      const extras = parseSyncExtras(data)
      if (data.action === 'syncRollback') {
        return { action: data.action, revision, extras, backup: parseBackupIndex(data) }
      }
      return { action: data.action, revision, extras }
    }
    case 'syncResetReview':
    case 'syncResetVault':
    case 'syncCreate':
    case 'syncCopy': {
      checkAllowedKeys(data, MUTATION_KEYS)
      const revision = parseMutationFields(data)
      return { action: data.action, revision }
    }
    case 'syncRestore': {
      checkAllowedKeys(data, RESTORE_KEYS)
      const revision = parseMutationFields(data)
      if (!Object.hasOwn(data, 'recoveryCode') || typeof data.recoveryCode !== 'string') {
        throw new PreviewError('invalid_request')
      }
      const recoveryCode = data.recoveryCode
      if (
        recoveryCode.length === 0 ||
        recoveryCode.length > MAX_RECOVERY_CODE_CHARS ||
        recoveryCode.includes('\0') ||
        recoveryCode.trim().length === 0
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'syncRestore', revision, recoveryCode }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function normalizeAccountId(raw: string | null): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  if (trimmed.length === 0 || /[\r\n\0]/.test(trimmed)) return null
  return trimmed
}

function keyHash(accountId: string): string {
  return createHash('sha256').update(accountId).digest('hex').slice(0, 16)
}

function accountDirHash(accountId: string): string {
  return createHash('sha256').update(accountId).digest('hex').slice(0, 32)
}

function errnoCodeOf(error: unknown): string | null {
  if (!error || typeof error !== 'object') return null
  const code = (error as NodeJS.ErrnoException).code
  return typeof code === 'string' ? code : null
}

function isPermissionErrno(error: unknown): boolean {
  const code = errnoCodeOf(error)
  return code === 'EACCES' || code === 'EPERM'
}

function isBase64MasterKey(text: unknown): text is string {
  if (typeof text !== 'string') return false
  const buf = Buffer.from(text, 'base64')
  return buf.length === SYNC_MASTER_KEY_BYTES && buf.toString('base64') === text
}

function parseEncryptedStoredKey(raw: unknown): StoredKeyRecord | null {
  if (!isPlainObject(raw)) return null
  const { version, masterKey, encrypted, plainText } = raw
  if (
    version !== KEY_FILE_VERSION ||
    encrypted !== true ||
    plainText !== false ||
    typeof masterKey !== 'string' ||
    masterKey.length === 0 ||
    masterKey.length > MAX_KEY_FILE_CHARS ||
    masterKey.length % 4 !== 0 ||
    !BASE64_RE.test(masterKey)
  ) {
    return null
  }
  return { version: 1, masterKey, encrypted: true, plainText: false }
}

function isCipherReady(cipher: IdentityCipher): Promise<boolean> {
  if (cipher.plainText()) return Promise.resolve(false)
  return Promise.resolve(cipher.available()).then(
    (available) => available === true && !cipher.plainText(),
    () => false,
  )
}

function assertContainedPath(profile: string, candidate: string): void {
  if (
    !isAbsolute(profile) ||
    profile.includes('\0') ||
    !isInside(candidate, profile, process.platform)
  ) {
    throw new InternalSyncError('storage')
  }
}

async function checkProfileEntry(
  profile: string,
  targetPath: string,
  folder: boolean,
): Promise<boolean> {
  assertContainedPath(profile, targetPath)
  const info = await lstat(targetPath).catch((error: unknown) => {
    if (errnoCodeOf(error) === 'ENOENT') return null
    if (isPermissionErrno(error)) throw new InternalSyncError('permissions')
    throw new InternalSyncError('storage')
  })
  if (!info) return false
  if (folder) {
    if (!info.isDirectory()) throw new InternalSyncError('storage')
  } else {
    if (!info.isFile() || info.nlink !== 1) throw new InternalSyncError('storage')
  }
  return true
}

async function checkDirectoryChain(profile: string, dirs: readonly string[]): Promise<void> {
  for (const dir of dirs) {
    await checkProfileEntry(profile, dir, true)
  }
}

async function checkFileAndTemp(profile: string, filePath: string): Promise<void> {
  await checkProfileEntry(profile, filePath, false)
  await checkProfileEntry(profile, `${filePath}.tmp`, false)
}

async function ensurePrivateDir(profile: string, dirPath: string): Promise<void> {
  assertContainedPath(profile, dirPath)
  await checkProfileEntry(profile, dirPath, true)
  if (process.platform !== 'win32') {
    await privateFolder(dirPath)
  }
}

function hasPreferencesDomain(domains: unknown[]): boolean {
  return (
    domains.length > 0 &&
    domains.every((domain) => isConfigSyncDomain(domain) && domain !== 'secrets')
  )
}

function pickSafeSyncSettings(
  snapshot: SettingsFile,
  selection: SyncSelection,
): Partial<SettingsFile> {
  const out: Record<string, Record<string, unknown>> = {}
  for (const [key, { section, field }] of selection.fields) {
    const group = snapshot[section] as unknown as Record<string, unknown> | undefined
    if (!isPlainObject(group) || !Object.hasOwn(group, field)) continue
    const raw = group[field]
    if (raw === undefined || !supportsThemePreference(selection.themeAvailability, key, raw))
      continue
    if (
      section === 'general' &&
      field === 'defaultAgent' &&
      raw !== null &&
      (typeof raw !== 'string' || !isHarnessId(raw))
    )
      continue
    out[section] ??= {}
    out[section]![field] = structuredClone(raw)
  }
  return out as Partial<SettingsFile>
}

function buildSafeExternalPatch(
  remoteSettings: Record<string, unknown>,
  selection: SyncSelection,
  currentSettings?: SettingsFile,
): Record<string, Record<string, unknown>> {
  const filtered: Record<string, unknown> = {}
  const parents = new Set<string>()
  for (const [dottedKey, value] of Object.entries(remoteSettings)) {
    if (value === undefined) continue
    const parentKey = splitSetting(dottedKey)?.parent ?? dottedKey
    const mapped = selection.fields.get(parentKey)
    if (!mapped) continue
    if (dottedKey === parentKey) {
      if (!supportsThemePreference(selection.themeAvailability, dottedKey, value)) continue
      if (mapped.section === 'general' && mapped.field === 'defaultAgent') {
        if (value !== null && (typeof value !== 'string' || !isHarnessId(value))) {
          continue
        }
      }
    }
    filtered[dottedKey] = value
    parents.add(parentKey)
  }
  const applied =
    parents.size > 0
      ? (applyPortableSettings(currentSettings ?? {}, filtered) as Record<string, unknown>)
      : {}
  const patch: Record<string, Record<string, unknown>> = {}
  for (const parentKey of parents) {
    const mapped = selection.fields.get(parentKey)
    if (!mapped) continue
    const sectionValue = applied[mapped.section]
    if (!isPlainObject(sectionValue) || !Object.hasOwn(sectionValue, mapped.field)) continue
    const candidate = sectionValue[mapped.field]
    if (
      candidate === undefined ||
      !supportsThemePreference(selection.themeAvailability, parentKey, candidate)
    )
      continue
    try {
      const validated = validateSettingsPatch({
        [mapped.section]: { [mapped.field]: structuredClone(candidate) },
      }) as Record<string, Record<string, unknown>>
      const sectionValidated = validated[mapped.section]
      if (!sectionValidated || !Object.hasOwn(sectionValidated, mapped.field)) continue
      patch[mapped.section] ??= {}
      patch[mapped.section]![mapped.field] = structuredClone(sectionValidated[mapped.field])
    } catch {
      // Skip individual remote values incompatible with this desktop schema without breaking sync.
    }
  }
  return patch
}

function isAbortLikeError(error: unknown): boolean {
  if (error instanceof SyncCancelledError) return true
  if (!error || typeof error !== 'object') return false
  const name = (error as { name?: unknown }).name
  const code = (error as { code?: unknown }).code
  return name === 'AbortError' || code === 'ABORT_ERR'
}

function classifyBackendError(error: unknown, signal?: AbortSignal): WireSyncProblem {
  if (error instanceof InternalSyncError) return error.problem
  if (error instanceof SyncCryptoError) return 'key'
  if (error instanceof PreviewError) {
    if (error.code === 'auth_required') return 'account'
    if (error.code === 'operation_restricted') return 'permissions'
    if (error.code === 'conflict') return 'conflict'
    return 'sync'
  }
  if (error instanceof SyncBackendError) {
    switch (error.code) {
      case 'unauthorized':
        return 'account'
      case 'pro_required':
        return 'permissions'
      case 'vault_generation_mismatch':
        return 'generation'
      case 'etag_mismatch':
        return 'conflict'
      case 'quota_exceeded':
        return 'sync'
      case 'http_error':
        if (error.status === 401) return 'account'
        if (error.status === 403) return 'permissions'
        if (error.status === 409) return 'generation'
        if (error.status === 412) return 'conflict'
        return 'network'
      case 'network':
        return 'network'
    }
  }
  if (error && typeof error === 'object') {
    const name = (error as { name?: unknown }).name
    if (name === 'NotSignedIn') return 'account'
    const status = (error as { status?: unknown }).status
    if (status === 401) return 'account'
    if (status === 403) return 'permissions'
    if (status === 409) return 'generation'
    if (status === 412) return 'conflict'
  }
  if (isPermissionErrno(error)) return 'permissions'
  if (isAbortLikeError(error) && !signal?.aborted) return 'network'
  if (error instanceof TypeError) return 'network'
  const code = errnoCodeOf(error)
  if (
    code === 'ECONNREFUSED' ||
    code === 'ECONNRESET' ||
    code === 'ETIMEDOUT' ||
    code === 'ENOTFOUND' ||
    code === 'EAI_AGAIN' ||
    code === 'EHOSTUNREACH' ||
    code === 'ENETUNREACH' ||
    (code !== null && code.startsWith('UND_ERR_'))
  ) {
    return 'network'
  }
  return 'network'
}

function classifyManagerErrorString(message: string | undefined): WireSyncProblem {
  if (!message) return 'sync'
  if (
    message.startsWith('Failed to authenticate or decrypt sync item ') ||
    message.startsWith('Invalid sync envelope') ||
    message.startsWith('Encrypted sync envelope is truncated') ||
    message.startsWith('Unsupported sync envelope') ||
    message.startsWith('Decrypted sync item ') ||
    message.startsWith('Sync master key must be')
  ) {
    return 'key'
  }
  if (message.startsWith('Vault generation mismatch:')) return 'generation'
  if (message === 'pro_required') return 'permissions'
  if (/\b(?:EACCES|EPERM)\b/.test(message)) return 'permissions'
  if (/\b(?:ENOSPC|EROFS|EIO|ENOENT|EISDIR|ENOTDIR|EBUSY|EMFILE|ENFILE)\b/.test(message)) {
    return 'storage'
  }
  return 'sync'
}

function createStrictIdentityCipher(cipher: IdentityCipher): IdentityCipher {
  return {
    available: () => isCipherReady(cipher),
    plainText: () => false,
    encrypt: async (value: string): Promise<Buffer> => {
      if (!(await isCipherReady(cipher))) {
        throw new CipherUnavailableError()
      }
      let out: Buffer
      try {
        out = await cipher.encrypt(value)
      } catch {
        throw new InternalSyncError('storage')
      }
      if (!Buffer.isBuffer(out) || out.length === 0) {
        throw new InternalSyncError('storage')
      }
      return out
    },
    decrypt: async (value: Buffer) => {
      if (!(await isCipherReady(cipher))) {
        throw new CipherUnavailableError()
      }
      return cipher.decrypt(value)
    },
  }
}

function sortVerificationCandidates(items: readonly SyncRemoteItemMeta[]): SyncRemoteItemMeta[] {
  const active = items.filter((item) => !item.deleted && isConfigSyncDomain(item.domain))
  active.sort((a, b) => {
    const aSettings = a.domain === 'settings' ? 0 : 1
    const bSettings = b.domain === 'settings' ? 0 : 1
    if (aSettings !== bSettings) return aSettings - bSettings
    if (a.domain !== b.domain) return a.domain.localeCompare(b.domain)
    return a.itemId.localeCompare(b.itemId)
  })
  return active
}

function isValidDecryptedVaultPayload(domain: ConfigSyncDomain, payload: unknown): boolean {
  if (!isPlainObject(payload)) return false
  if (domain === 'settings') {
    return payload.kind === 'settings_group' && isPlainObject(payload.fields)
  }
  return payload.kind === 'collection_item' && typeof payload.itemId === 'string'
}

function autoSyncOutcomeOf(snapshot: WireSyncSnapshot): AutoSyncOutcome {
  if (snapshot.state === 'ready' && !snapshot.problem) return 'ok'
  if (snapshot.state === 'cloud-off' || snapshot.state === 'signed-out') return 'skipped'
  if (snapshot.state === 'no-key' || snapshot.state === 'unavailable') return 'blocked'
  switch (snapshot.problem) {
    case 'network':
    case 'sync':
    case 'storage':
      return 'retry'
    default:
      return 'blocked'
  }
}

function createOfflineTakeoverBackend(): SyncStorageBackend {
  const unavailable = async (): Promise<never> => {
    throw new PreviewError('operation_restricted')
  }
  return {
    id: 'takeover-local',
    status: unavailable,
    list: unavailable,
    get: unavailable,
    put: unavailable,
    delete: unavailable,
    reset: unavailable,
  }
}

export class LiveConfigSync {
  private readonly cipher: IdentityCipher
  private readonly now: () => number
  private closed = false
  private readonly vaultReset = new VaultReset()
  private generation = 0
  private revision = 0
  private desktopResume?: DesktopSyncResumeState
  private desktopRehydrating?: {
    generation: number
    accountId: string
    promise: Promise<void>
  }
  private hasPublishedSnapshot = false
  private hasValidRevision = false
  private hasPendingResetReview = false
  private compareTicket?: string
  private lastRevisionAccountId: string | null = null
  private lastRevisionCloud = false
  private lastRevisionBackups: BackupSummary[] = []
  private lastProblem?: WireSyncProblem
  private acceptNextGenerationReset = false
  private lastClientReview?: PendingClientReview
  private workspaceReview?: {
    accountId: string
    selection: SyncSelection
    review: WorkspaceReview
    backup?: BackupSummary
  }
  private binding?: {
    accountId: string
    preferences: SyncPreferences
    replayDesktop: boolean
    statistics?: WireSyncSnapshot['statistics']
    detach?: () => void
  }
  private pendingPeer?: () => void
  private detachHandoff?: () => void
  private handoffPeers: HandoffPeer[] = []
  private outgoing?: WireHandoff
  private relayFailed = false
  private activeOperation: ActiveOperation | null = null
  private auto: AutoSync | null = null
  private automaticSync: Promise<void> | null = null
  private readonly drainingOps = new Set<Promise<void>>()
  private readonly drainingByAccount = new Map<string, Set<Promise<void>>>()

  constructor(private readonly deps: LiveConfigSyncDeps) {
    this.cipher = deps.cipher ?? liveIdentityCipher
    this.now = deps.now ?? (() => Date.now())
    if (deps.autoSync) {
      this.startAutomatic(deps.autoSync)
    }
  }

  /**
   * Starts background automatic sync (startup pull, periodic pull, reconnect, and debounced
   * local-change uploads) aligned with upstream `ConfigSyncService.startAutomatic`.
   */
  startAutomatic(environment: AutoSyncEnvironment & { folders?: readonly string[] }): void {
    if (this.closed || this.auto) return
    const folders =
      environment.folders ??
      [USER_COMMANDS_DIR, USER_ROLES_DIR, 'workflows'].map((folder) =>
        join(this.deps.profile, folder),
      )
    this.auto = new AutoSync({
      hostReady: () => environment.hostReady(),
      handOver: () =>
        typeof environment.handOver === 'function' ? environment.handOver() : Promise.resolve(),
      online: () => environment.online(),
      folders,
      enabled: () =>
        !this.closed &&
        this.deps.cloud() &&
        !!this.binding &&
        this.binding.preferences.enabled &&
        this.hasSelectedSyncScope(this.binding.preferences),
      ready: () => this.canAutoSync(),
      changes: () => this.pendingAutoSyncChanges(),
      sync: () => this.runAutomaticSync(),
      // Never leak raw backend or proxy error strings into warnings.
      warn: () => this.deps.warn?.('Automatic config sync failed'),
    })
    this.auto.update()
  }

  /** Notifies automatic sync that a synced local setting or workspace item may have changed. */
  localChanged(): void {
    this.auto?.localChanged()
  }

  /** Notifies automatic sync that the computer woke from sleep or became active again. */
  resumed(): void {
    this.auto?.request()
  }

  /** Notifies automatic sync that sign-in, cloud state, or backend selection changed. */
  onAccountChanged(): void {
    this.auto?.update()
    this.auto?.accountChanged()
  }

  /** Flushes pending debounced local changes before shutdown, then stops automatic sync. */
  async flushAutomatic(timeoutMs?: number): Promise<void> {
    await this.auto?.flush(timeoutMs)
  }

  private hasSelectedSyncScope(preferences: SyncPreferences): boolean {
    return (
      preferences.settings ||
      preferences.clientPrefs ||
      (!!preferences.collections && Object.keys(preferences.collections).length > 0)
    )
  }

  private async canAutoSync(): Promise<boolean> {
    if (this.closed || !this.deps.cloud() || !this.binding?.preferences.enabled) return false
    const accountId = normalizeAccountId(this.deps.accountId())
    if (!accountId || this.binding.accountId !== accountId) return false
    if (!(await isCipherReady(this.cipher))) return false
    try {
      await this.checkPathsReadOnly(accountId)
      const inspected = await this.inspectKeyReadOnly(accountId)
      if (inspected.kind !== 'present') return false
      inspected.masterKey.fill(0)
      const meta = await this.inspectLocalMetaReadOnly(accountId)
      return meta.kind === 'ok'
    } catch {
      return false
    }
  }

  private async pendingAutoSyncChanges(): Promise<string | null> {
    if (
      this.closed ||
      this.activeOperation ||
      this.lastClientReview ||
      this.workspaceReview?.review.pending ||
      !this.binding?.preferences.enabled
    ) {
      return null
    }
    const opGen = this.generation
    const binding = this.binding
    const accountId = normalizeAccountId(this.deps.accountId())
    if (!accountId || binding.accountId !== accountId || !this.deps.cloud()) return null
    const selection = selectedKeys(configuredExtras(binding.preferences), binding.preferences)
    if (
      selection.collections &&
      (!this.deps.workspace ||
        collections.some(
          (c) => selection.collections?.[c] && !this.deps.workspace?.supported.includes(c),
        ))
    ) {
      return null
    }
    const deviceId = await this.resolveDeviceId(accountId, opGen).catch(() => null)
    if (!deviceId || !this.isAlive(opGen, accountId) || this.binding !== binding) return null
    const abort = new AbortController()
    const telemetry: RunTelemetry = {
      cancelled: false,
      applyError: null,
      storageError: null,
      backendFailure: null,
      unresolvedPutFailures: new Map(),
    }
    const manager = this.createManager(
      accountId,
      deviceId,
      opGen,
      abort.signal,
      createOfflineTakeoverBackend(),
      telemetry,
      selection,
    )
    try {
      const changes = await manager.pendingLocalChanges()
      if (!this.isAlive(opGen, accountId) || this.binding !== binding) return null
      return changes
    } catch {
      return null
    } finally {
      abort.abort()
      await manager.dispose().catch(() => {})
    }
  }

  private runAutomaticSync(): Promise<void> {
    this.automaticSync ??= (async () => {
      const opGen = this.generation
      const binding = this.binding
      const accountId = normalizeAccountId(this.deps.accountId())
      if (
        this.closed ||
        !this.deps.cloud() ||
        !binding?.preferences.enabled ||
        !accountId ||
        binding.accountId !== accountId ||
        this.activeOperation ||
        this.lastClientReview ||
        this.workspaceReview?.review.pending
      ) {
        return
      }
      let reported = false
      const hadActive = () => this.activeOperation !== null
      try {
        const snapshot = await this.runMutation({
          action: 'syncNow',
          revision: this.revision,
          extras: configuredExtras(binding.preferences),
        })
        reported = true
        if (this.isAlive(opGen, accountId) && snapshot.revision === this.revision) {
          this.publishSnapshot(snapshot)
        }
      } catch (error) {
        if (!reported && !hadActive()) {
          if (error instanceof PreviewError && error.code === 'session_busy') {
            this.auto?.ended('retry')
          } else if (
            error instanceof PreviewError &&
            (error.code === 'operation_restricted' || error.code === 'conflict')
          ) {
            this.auto?.ended('skipped')
          } else {
            this.auto?.ended('retry')
          }
        }
      }
    })().finally(() => {
      this.automaticSync = null
    })
    return this.automaticSync
  }

  get running(): boolean {
    return this.activeOperation !== null
  }

  private publishSnapshot(snapshot: WireSyncSnapshot): void {
    this.hasPublishedSnapshot = true
    this.deps.publish?.(snapshot)
  }

  private clearVaultReset(): void {
    this.vaultReset.clear()
    this.hasPendingResetReview = false
  }

  /**
   * Restores cold Rust sync revision/scope metadata without eager disk or
   * network I/O. Backups and saved preferences are lazily rehydrated on the
   * first matching mutation or resume.
   */
  restoreDesktopState(raw: unknown): void {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.activeOperation) throw new PreviewError('session_busy')
    const parsed = parseConfigSyncDesktopResume(raw)
    if (this.hasPublishedSnapshot) {
      const next = parsed.revision + this.revision
      if (!Number.isSafeInteger(next) || next < 1) throw new PreviewError('invalid_request')
      this.revision = next
      return
    }
    this.revision = parsed.revision
    this.hasValidRevision = false
    this.hasPendingResetReview = false
    this.lastRevisionAccountId = null
    this.lastRevisionCloud = false
    this.lastRevisionBackups = []
    this.desktopRehydrating = undefined
    this.desktopResume =
      parsed.cloud !== undefined
        ? {
            revision: parsed.revision,
            cloud: parsed.cloud,
            accountHash: parsed.accountHash ?? null,
            ...(parsed.backupCount !== undefined ? { backupCount: parsed.backupCount } : {}),
          }
        : undefined
  }

  sleepDesktopState(): ConfigSyncDesktopResume | undefined {
    if (this.closed || this.activeOperation || this.revision === 0) return undefined
    if (this.desktopResume && this.desktopResume.revision === this.revision) {
      return {
        revision: this.desktopResume.revision,
        cloud: this.desktopResume.cloud,
        accountHash: this.desktopResume.accountHash,
        ...(this.desktopResume.backupCount !== undefined
          ? { backupCount: this.desktopResume.backupCount }
          : {}),
      }
    }
    const reusable =
      this.hasValidRevision &&
      !this.hasPendingResetReview &&
      !this.lastClientReview &&
      !this.workspaceReview &&
      !this.outgoing &&
      this.handoffPeers.length === 0 &&
      !this.compareTicket
    if (!reusable) {
      return { revision: this.revision }
    }
    const accountHash =
      this.lastRevisionCloud && this.lastRevisionAccountId
        ? accountDirHash(this.lastRevisionAccountId)
        : null
    return {
      revision: this.revision,
      cloud: this.lastRevisionCloud,
      accountHash,
      ...(this.lastRevisionCloud && accountHash !== null
        ? { backupCount: this.lastRevisionBackups.length }
        : {}),
    }
  }

  invalidate(): void {
    this.clearVaultReset()
    this.desktopResume = undefined
    this.desktopRehydrating = undefined
    this.hasValidRevision = false
    this.compareTicket = undefined
    this.stopListening()
    this.outgoing = undefined
    this.handoffPeers = []
    this.generation += 1
    this.revision += 1
    this.lastRevisionAccountId = null
    this.lastRevisionCloud = false
    this.lastRevisionBackups = []
    this.lastProblem = undefined
    this.acceptNextGenerationReset = false
    this.lastClientReview = undefined
    this.workspaceReview = undefined
    const active = this.activeOperation
    this.activeOperation = null
    if (active) {
      active.abort.abort()
      if (active.manager) {
        void active.manager.dispose().catch(() => {})
      }
    }
  }

  async close(): Promise<void> {
    if (this.closed) {
      await Promise.allSettled([...this.drainingOps])
      return
    }
    this.closed = true
    this.auto?.stop()
    this.invalidate()
    await Promise.allSettled([...this.drainingOps])
  }

  private syncDir(): string {
    return join(this.deps.profile, 'sync')
  }

  private accountsRootDir(): string {
    return join(this.syncDir(), 'accounts')
  }

  private accountDataDir(accountId: string): string {
    return join(this.accountsRootDir(), accountDirHash(accountId))
  }

  private keyFilePath(accountId: string): string {
    return join(this.syncDir(), `sync-key-${keyHash(accountId)}.json`)
  }

  private isAlive(opGen: number, expectedAccountId?: string): boolean {
    if (this.closed || opGen !== this.generation) return false
    if (expectedAccountId !== undefined) {
      if (!this.deps.cloud()) return false
      if (normalizeAccountId(this.deps.accountId()) !== expectedAccountId) return false
    }
    return true
  }

  private assertAlive(opGen: number, expectedAccountId?: string): void {
    if (!this.isAlive(opGen, expectedAccountId)) {
      throw new SyncCancelledError()
    }
  }

  private issueSnapshot(
    opGen: number,
    accountId: string | null,
    cloud: boolean,
    fields: Omit<WireSyncSnapshot, 'action' | 'revision' | 'clientConflict'> & {
      meta?: LocalMetaInspection
      review?: PendingClientReview
    },
  ): WireSyncSnapshot {
    if (this.closed || opGen !== this.generation) {
      throw new PreviewError('operation_restricted')
    }
    this.clearVaultReset()
    this.desktopResume = undefined
    this.hasValidRevision = true
    this.hasPendingResetReview = fields.resetReview === true
    const revision = ++this.revision
    this.compareTicket = undefined
    this.lastRevisionAccountId = accountId
    this.lastRevisionCloud = cloud
    this.lastProblem = fields.problem
    const out: WireSyncSnapshot = {
      action: 'sync',
      revision,
      state: fields.state,
      hasKey: fields.hasKey,
    }
    if (fields.lastSyncAt !== undefined) out.lastSyncAt = fields.lastSyncAt
    if (fields.pulled !== undefined) out.pulled = fields.pulled
    if (fields.pushed !== undefined) out.pushed = fields.pushed
    const meta = fields.meta
    this.lastClientReview = fields.review
    if (fields.review) out.clientConflict = fields.review.conflict
    this.lastRevisionBackups = meta?.backups ?? []
    if (meta) {
      out.backupCount = meta.backups.length
      out.backups = meta.backups.map(({ createdAt, sizeBytes }) => ({ createdAt, sizeBytes }))
      if (meta.usedBytes !== undefined) out.usedBytes = meta.usedBytes
      if (meta.quotaBytes !== undefined) out.quotaBytes = meta.quotaBytes
    }
    if (!fields.hasKey) {
      if (
        fields.state === 'no-key' &&
        accountId &&
        cloud &&
        (this.deps.publish || this.deps.workspace)
      )
        out.freshThemes = !!this.deps.workspace?.supported.includes('themes')
      this.stopListening()
      this.workspaceReview = undefined
    }
    this.handoffPeers = []
    const handoff = this.deps.relay?.handoff
    if (accountId && cloud && handoff && ['ready', 'no-key', 'error'].includes(fields.state)) {
      if (fields.hasKey) {
        const incoming = handoff.incomingFor(accountId)
        if (incoming) out.handoff = incoming
        if (
          fields.state === 'error' &&
          (fields.problem === 'key' || fields.problem === 'generation')
        ) {
          this.handoffPeers = handoff.peers()
          out.handoffPeers = this.handoffPeers.map(({ name }) => name)
        }
      } else if (fields.state === 'no-key' || this.outgoing) {
        this.handoffPeers = handoff.peers()
        out.handoffPeers = this.handoffPeers.map(({ name }) => name)
      }
      if (this.outgoing) out.handoff = { ...this.outgoing }
    }
    if (
      fields.hasKey &&
      (this.deps.publish || this.binding || this.deps.workspace || fields.resetReview)
    ) {
      if (this.deps.workspace) {
        const review =
          this.workspaceReview?.accountId === accountId ? this.workspaceReview.review : undefined
        out.workspace = review
          ? structuredClone(review.summary)
          : { supported: [...this.deps.workspace.supported] }
        if (
          out.workspace.conflicts?.some((item) => item.documents) &&
          this.binding?.accountId === accountId &&
          this.binding?.preferences.enabled
        ) {
          this.compareTicket = randomBytes(16).toString('hex')
          out.workspace.compareTicket = this.compareTicket
        }
      }
      out.preferences = {
        ...(this.binding?.accountId === accountId
          ? this.binding.preferences
          : {
              ...defaultSyncPreferences,
              relayPush: !!this.deps.relay && this.deps.initialRelayPush?.() === true,
              autoTrustHandoff: true,
              executableGate: false,
            }),
      }
      if (this.binding?.accountId === accountId && this.binding.statistics)
        out.statistics = { ...this.binding.statistics }
      out.relayAvailable = !!this.deps.relay
      if (this.relayFailed) out.relayFailed = true
    }
    if (fields.problem !== undefined) out.problem = fields.problem
    if (fields.copied !== undefined) out.copied = fields.copied
    if (fields.rolledBack !== undefined) out.rolledBack = fields.rolledBack
    if (fields.resetReview) out.resetReview = true
    if (fields.resetCompleted) out.resetCompleted = true
    return out
  }

  private async checkPathsReadOnly(accountId: string): Promise<void> {
    const syncDir = this.syncDir()
    const accountsRoot = this.accountsRootDir()
    const dataDir = this.accountDataDir(accountId)
    const backupsDir = join(dataDir, 'backups')
    await checkDirectoryChain(this.deps.profile, [syncDir, accountsRoot, dataDir, backupsDir])
    await checkFileAndTemp(this.deps.profile, this.keyFilePath(accountId))
    await checkFileAndTemp(this.deps.profile, join(dataDir, 'state.json'))
    await checkFileAndTemp(this.deps.profile, join(dataDir, 'approvals.json'))
    await checkFileAndTemp(this.deps.profile, this.preferencesFile(accountId))
    await checkFileAndTemp(this.deps.profile, join(backupsDir, 'index.json'))
    const backupsExist = await checkProfileEntry(this.deps.profile, backupsDir, true)
    if (backupsExist) {
      const entries = await readdir(backupsDir).catch((error: unknown) => {
        if (isPermissionErrno(error)) throw new InternalSyncError('permissions')
        throw new InternalSyncError('storage')
      })
      for (const name of entries) {
        await checkProfileEntry(this.deps.profile, join(backupsDir, name), false)
      }
    }
  }

  private async inspectKeyReadOnly(accountId: string): Promise<KeyInspection> {
    const file = this.keyFilePath(accountId)
    const exists = await checkProfileEntry(this.deps.profile, file, false)
    if (!exists) return { kind: 'missing' }

    const read = await readJsonFile(file)
    if (read.kind === 'missing') return { kind: 'missing' }
    if (read.kind !== 'ok') return { kind: 'corrupt', problem: 'storage' }

    const parsed = parseEncryptedStoredKey(read.value)
    if (!parsed) return { kind: 'corrupt', problem: 'storage' }

    if (!(await isCipherReady(this.cipher))) {
      throw new CipherUnavailableError()
    }
    try {
      const { result } = await this.cipher.decrypt(Buffer.from(parsed.masterKey, 'base64'))
      if (!isBase64MasterKey(result)) {
        return { kind: 'corrupt', problem: 'key' }
      }
      return { kind: 'present', masterKey: new Uint8Array(Buffer.from(result, 'base64')) }
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      return { kind: 'corrupt', problem: 'key' }
    }
  }

  private async inspectLocalMetaReadOnly(
    accountId: string,
  ): Promise<LocalMetaInspection | LocalMetaCorrupt> {
    const dataDir = this.accountDataDir(accountId)
    const stateFile = join(dataDir, 'state.json')
    const backupIndexFile = join(dataDir, 'backups', 'index.json')

    let lastSyncAt: number | undefined
    const quota: Pick<LocalMetaInspection, 'usedBytes' | 'quotaBytes'> = {}
    const stateRead = await readJsonFile(stateFile)
    if (stateRead.kind === 'unreadable') {
      return { kind: 'corrupt', problem: 'storage' }
    }
    if (stateRead.kind === 'ok') {
      if (!isPlainObject(stateRead.value) || stateRead.value.version !== STATE_FILE_VERSION) {
        return { kind: 'corrupt', problem: 'storage' }
      }
      for (const key of ['usedBytes', 'quotaBytes'] as const) {
        const bytes = stateRead.value[key]
        if (bytes === undefined || bytes === null) continue
        if (typeof bytes !== 'number' || !Number.isSafeInteger(bytes) || bytes < 0)
          return { kind: 'corrupt', problem: 'storage' }
        quota[key] = bytes
      }
      const rawLast = stateRead.value.lastSyncAt
      if (rawLast !== null && rawLast !== undefined) {
        if (typeof rawLast !== 'number' || !Number.isSafeInteger(rawLast) || rawLast < 0) {
          return { kind: 'corrupt', problem: 'storage' }
        }
        lastSyncAt = rawLast
      }
    }

    const backups: BackupSummary[] = []
    const indexRead = await readJsonFile(backupIndexFile)
    if (indexRead.kind === 'unreadable') {
      return { kind: 'corrupt', problem: 'storage' }
    }
    if (indexRead.kind === 'ok') {
      if (
        !isPlainObject(indexRead.value) ||
        indexRead.value.version !== BACKUP_INDEX_VERSION ||
        !Array.isArray(indexRead.value.snapshots)
      ) {
        return { kind: 'corrupt', problem: 'storage' }
      }
      if (indexRead.value.snapshots.length > SYNC_MAX_BACKUPS)
        return { kind: 'corrupt', problem: 'storage' }
      for (const snapshot of indexRead.value.snapshots) {
        if (
          !isPlainObject(snapshot) ||
          typeof snapshot.id !== 'string' ||
          !/^snap_\d+_[a-f0-9]{8}$/.test(snapshot.id) ||
          typeof snapshot.createdAt !== 'number' ||
          !Number.isSafeInteger(snapshot.createdAt) ||
          snapshot.createdAt < 0 ||
          typeof snapshot.sizeBytes !== 'number' ||
          !Number.isSafeInteger(snapshot.sizeBytes) ||
          snapshot.sizeBytes < 0 ||
          !Array.isArray(snapshot.domains) ||
          !hasPreferencesDomain(snapshot.domains) ||
          backups.some((entry) => entry.id === snapshot.id)
        ) {
          return { kind: 'corrupt', problem: 'storage' }
        }
        backups.push({
          id: snapshot.id,
          createdAt: snapshot.createdAt,
          sizeBytes: snapshot.sizeBytes,
        })
      }
    }

    return {
      kind: 'ok',
      ...(lastSyncAt !== undefined ? { lastSyncAt } : {}),
      ...quota,
      backups,
    }
  }

  private createGuardedKeyStore(
    accountId: string,
    opGen: number,
    telemetry?: RunTelemetry,
  ): SyncKeyStore {
    const inner = new SafeStorageSyncKeyStore(
      this.syncDir(),
      createStrictIdentityCipher(this.cipher),
    )
    const recordStorage = (error: unknown): never => {
      if (telemetry && !(error instanceof SyncCancelledError)) {
        telemetry.storageError = error
      }
      throw error
    }
    return {
      hasKey: async (id: string): Promise<boolean> => {
        this.assertAlive(opGen, accountId)
        if (id !== accountId) throw new InternalSyncError('account')
        try {
          const inspected = await this.inspectKeyReadOnly(accountId)
          if (inspected.kind === 'present') {
            inspected.masterKey.fill(0)
            return true
          }
          if (inspected.kind === 'corrupt') {
            throw new InternalSyncError(inspected.problem)
          }
          return false
        } catch (error) {
          return recordStorage(error)
        }
      },
      loadKey: async (
        id: string,
      ): Promise<{ masterKey: Uint8Array; plainText: boolean } | null> => {
        this.assertAlive(opGen, accountId)
        if (id !== accountId) throw new InternalSyncError('account')
        try {
          const inspected = await this.inspectKeyReadOnly(accountId)
          if (inspected.kind === 'missing') return null
          if (inspected.kind === 'corrupt') {
            throw new InternalSyncError(inspected.problem)
          }
          inspected.masterKey.fill(0)
          // Only delegate to SafeStorageSyncKeyStore after verifying the file is valid encrypted JSON.
          await checkFileAndTemp(this.deps.profile, this.keyFilePath(accountId))
          const loaded = await inner.loadKey(accountId)
          if (!loaded || loaded.plainText) {
            throw new InternalSyncError('storage')
          }
          return loaded
        } catch (error) {
          return recordStorage(error)
        }
      },
      saveKey: async (id: string, masterKey: Uint8Array): Promise<{ plainText: boolean }> => {
        this.assertAlive(opGen, accountId)
        if (id !== accountId) throw new InternalSyncError('account')
        if (!(await isCipherReady(this.cipher))) {
          throw new CipherUnavailableError()
        }
        try {
          await checkDirectoryChain(this.deps.profile, [this.syncDir()])
          await checkFileAndTemp(this.deps.profile, this.keyFilePath(accountId))
          await ensurePrivateDir(this.deps.profile, this.syncDir())
          const saved = await inner.saveKey(accountId, masterKey)
          if (saved.plainText) {
            throw new InternalSyncError('storage')
          }
          return saved
        } catch (error) {
          return recordStorage(error)
        }
      },
      deleteKey: async (): Promise<void> => {
        // GPUI manual preference sync never deletes the local master key.
        throw new InternalSyncError('storage')
      },
    }
  }

  private createGuardedBackend(
    rawBackend: SyncStorageBackend,
    accountId: string,
    opGen: number,
    signal: AbortSignal,
    telemetry: RunTelemetry,
  ): SyncStorageBackend {
    const guardCall = async <T>(fn: () => Promise<T>): Promise<T> => {
      if (signal.aborted || !this.isAlive(opGen, accountId)) {
        telemetry.cancelled = true
        throw new SyncCancelledError()
      }
      try {
        const result = await fn()
        if (signal.aborted || !this.isAlive(opGen, accountId)) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        return result
      } catch (error) {
        if (
          signal.aborted ||
          !this.isAlive(opGen, accountId) ||
          error instanceof SyncCancelledError
        ) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        telemetry.backendFailure = classifyBackendError(error, signal)
        throw error
      }
    }

    return {
      id: rawBackend.id,
      status: () => guardCall(() => rawBackend.status()),
      list: (params) =>
        guardCall(async () => {
          const page = await rawBackend.list(params)
          // Only the single canonical mobile preferences item is supported.
          // Leave future collections untouched, including their tombstones.
          return {
            ...page,
            items: page.items.filter(
              (entry) => entry.domain !== 'client-prefs' || entry.itemId === CLIENT_PREFS_WIRE_ID,
            ),
          }
        }),
      get: (domain, itemId) => guardCall(() => rawBackend.get(domain, itemId)),
      put: async (params) => {
        const result = await guardCall(() => rawBackend.put(params))
        const putKey = `${params.domain}\0${params.itemId}`
        if (result.ok) {
          telemetry.unresolvedPutFailures.delete(putKey)
        } else if (result.reason === 'etag_mismatch') {
          telemetry.unresolvedPutFailures.set(putKey, 'conflict')
        } else if (result.reason === 'quota_exceeded') {
          telemetry.unresolvedPutFailures.set(putKey, 'sync')
        } else if (result.reason === 'vault_generation_mismatch') {
          telemetry.unresolvedPutFailures.set(putKey, 'generation')
        } else if (result.reason === 'pro_required') {
          telemetry.unresolvedPutFailures.set(putKey, 'permissions')
        }
        return result
      },
      delete: (params) => guardCall(() => rawBackend.delete(params)),
      reset: async () => {
        throw new InternalSyncError('permissions')
      },
    }
  }

  private async refreshThemeAvailability(
    selection: SyncSelection,
    accountId: string,
    opGen: number,
  ): Promise<void> {
    if (!selection.useThemePreferences) return
    selection.themeAvailability = await this.deps.workspace?.readThemeAvailability?.()
    this.assertAlive(opGen, accountId)
  }

  private createSafeAdapter(
    accountId: string,
    opGen: number,
    signal: AbortSignal,
    telemetry: RunTelemetry,
    selection: SyncSelection,
    deviceId: string,
  ): LocalSyncAdapter {
    const workspace = selection.collections
      ? this.deps.workspace?.create(selection.collections, deviceId, () => {
          if (signal.aborted) throw new SyncCancelledError()
          this.assertAlive(opGen, accountId)
        })
      : undefined
    if (selection.collections && !workspace) throw new PreviewError('operation_restricted')
    return {
      readLocalInput: async (): Promise<LocalSyncInput> => {
        if (signal.aborted || !this.isAlive(opGen, accountId)) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        const local = await workspace?.readLocalInput()
        await this.refreshThemeAvailability(selection, accountId, opGen)
        this.assertAlive(opGen, accountId)
        return {
          ...local,
          settings: pickSafeSyncSettings(this.deps.settings.snapshot(), selection),
        }
      },
      applyRemoteChanges: async (batch: SyncApplyBatch): Promise<SyncApplyResult | void> => {
        if (signal.aborted || !this.isAlive(opGen, accountId)) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        try {
          const changes: SyncApplyBatch = {
            settings: {},
            upserts: batch.upserts.filter((v) => v.domain !== 'client-prefs'),
            deletes: batch.deletes.filter((v) => v.domain !== 'client-prefs'),
          }
          let outcome: SyncApplyResult | void = undefined
          if (changes.upserts.length || changes.deletes.length) {
            if (!workspace) throw new InternalSyncError('permissions')
            outcome = await workspace.applyRemoteChanges(changes)
            const outcomes = [...(outcome?.upserts ?? []), ...(outcome?.deletes ?? [])]
            if (outcomes.some((item) => item.status === 'failed'))
              throw new InternalSyncError('storage')
            telemetry.deferred =
              (telemetry.deferred ?? 0) +
              outcomes.filter(
                (item) =>
                  item.status === 'deferred' &&
                  !(
                    item.domain === 'optional' &&
                    (item.reason === 'backup_only' || item.reason === 'single_host_remote_owner')
                  ),
              ).length
          }
          this.assertAlive(opGen, accountId)
          await this.refreshThemeAvailability(selection, accountId, opGen)
          this.assertAlive(opGen, accountId)
          const currentSettings = this.deps.settings.snapshot()
          const patch = selection.desktop
            ? buildSafeExternalPatch(batch.settings, selection, currentSettings)
            : {}
          if (selection.client) {
            for (const upsert of batch.upserts) {
              if (upsert.domain !== 'client-prefs' || upsert.itemId !== CLIENT_PREFS_ID) continue
              const mobile = buildSafeExternalPatch(
                clientFields(upsert.value),
                selection,
                currentSettings,
              )
              // As in DesktopLocalSyncAdapter (#7774), explicit desktop changes win over
              // the lightweight copy per field in the same transaction.
              for (const [section, fields] of Object.entries(mobile)) {
                const existing = patch[section]
                if (!existing) {
                  patch[section] = fields
                } else {
                  for (const [field, value] of Object.entries(fields)) {
                    if (!Object.hasOwn(existing, field)) existing[field] = value
                  }
                }
              }
            }
          }
          if (Object.keys(patch).length)
            await this.deps.settings.applyExternalPatch(patch, { fromSync: true })
          return outcome
        } catch (error) {
          telemetry.applyError = error
          throw new InternalSyncError(isPermissionErrno(error) ? 'permissions' : 'storage')
        }
      },
      restoreBackupState: async (snapshotState: ExportedSyncItems): Promise<void> => {
        if (signal.aborted || !this.isAlive(opGen, accountId)) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        const patch = buildSafeExternalPatch(
          snapshotState.settings,
          selection,
          this.deps.settings.snapshot(),
        )
        if (Object.keys(patch).length === 0) return
        try {
          await this.deps.settings.applyExternalPatch(patch, { fromSync: true })
        } catch (error) {
          telemetry.applyError = error
          throw new InternalSyncError(isPermissionErrno(error) ? 'permissions' : 'storage')
        }
      },
    }
  }

  private async waitForDrainingAccount(
    accountId: string,
    opGen: number,
    selfMarker: Promise<void>,
  ): Promise<void> {
    while (true) {
      this.assertAlive(opGen, accountId)
      const pending = this.drainingByAccount.get(accountId)
      const others = pending ? [...pending].filter((entry) => entry !== selfMarker) : []
      if (others.length === 0) return
      await Promise.allSettled(others)
    }
  }

  private registerDraining(accountId: string | null, marker: Promise<void>): void {
    this.drainingOps.add(marker)
    if (accountId) {
      let bucket = this.drainingByAccount.get(accountId)
      if (!bucket) {
        bucket = new Set()
        this.drainingByAccount.set(accountId, bucket)
      }
      bucket.add(marker)
    }
    void marker.finally(() => {
      this.drainingOps.delete(marker)
      if (accountId) {
        const bucket = this.drainingByAccount.get(accountId)
        bucket?.delete(marker)
        if (bucket && bucket.size === 0) {
          this.drainingByAccount.delete(accountId)
        }
      }
    })
  }

  private preferencesFile(accountId: string): string {
    return join(this.accountDataDir(accountId), 'desktop-preferences.json')
  }

  private stopListening(): void {
    this.detachHandoff?.()
    this.detachHandoff = undefined
    const previous = this.binding
    this.binding = undefined
    this.pendingPeer = undefined
    this.relayFailed = false
    previous?.detach?.()
    this.auto?.update()
  }

  private activate(
    accountId: string,
    opGen: number,
    preferences: SyncPreferences,
    deviceId: string | null,
  ): void {
    this.assertAlive(opGen, accountId)
    const previous = this.binding?.accountId === accountId ? this.binding : undefined
    const replayDesktop =
      !previous ||
      previous.replayDesktop ||
      !previous.preferences.settings ||
      (preferences.layout && !previous.preferences.layout) ||
      (preferences.usage && !previous.preferences.usage) ||
      (preferences.terminal && !previous.preferences.terminal)
    this.stopListening()
    this.binding = { accountId, preferences, replayDesktop }
    this.auto?.update()
    const binding = this.binding
    const { relay } = this.deps
    const active = () => this.binding === binding && this.isAlive(opGen, accountId)
    if (preferences.enabled && relay?.handoff) {
      this.detachHandoff = relay.handoff.offer({
        accountId,
        active,
        autoTrust: preferences.autoTrustHandoff === true,
        publish: () => {
          if (!active()) return
          void this.handleStatus().then(
            (snapshot) => {
              if (active() && this.revision === snapshot.revision) this.publishSnapshot(snapshot)
            },
            () => {
              if (active())
                this.publishSnapshot(
                  this.issueSnapshot(opGen, accountId, true, {
                    state: 'error',
                    hasKey: true,
                    problem: 'storage',
                  }),
                )
            },
          )
        },
        readKey: async () => {
          if (!active() || !(await isCipherReady(this.cipher))) return null
          const id = await this.resolveDeviceId(accountId, opGen)
          if (!active() || !id) return null
          await this.checkPathsReadOnly(accountId)
          const key = await this.inspectKeyReadOnly(accountId)
          if (key.kind !== 'present') return null
          if (!active()) {
            key.masterKey.fill(0)
            return null
          }
          return { deviceId: id, masterKey: key.masterKey }
        },
      })
    }
    if (
      !preferences.enabled ||
      !preferences.relayPush ||
      !relay ||
      !deviceId ||
      (!preferences.settings && !preferences.clientPrefs && !preferences.collections)
    )
      return
    const selection = selectedKeys(configuredExtras(preferences), preferences)
    const receive = () => {
      if (!active() || this.lastClientReview || this.workspaceReview?.review.pending) return
      // Coalesce notifications while a manual operation owns the manager. It
      // may finish with a review, sign out, or replace this device's grant.
      if (this.activeOperation) {
        this.pendingPeer = receive
        return
      }
      void this.runMutation({
        action: 'syncNow',
        revision: this.revision,
        extras: configuredExtras(preferences),
      }).then(
        (snapshot) => {
          if (this.isAlive(opGen, accountId) && snapshot.revision === this.revision)
            this.publishSnapshot(snapshot)
        },
        () => {
          if (active()) {
            this.publishSnapshot(
              this.issueSnapshot(opGen, accountId, true, {
                state: 'error',
                hasKey: true,
                problem: 'sync',
              }),
            )
          }
        },
      )
    }
    binding.detach = relay.listen(
      {
        accountId,
        deviceId,
        groups: new Set(
          selection.desktop ? [...selection.fields.values()].map(({ section }) => section) : [],
        ),
        client: selection.client,
        collections: selection.collections,
        active,
      },
      receive,
    )
  }

  private ensureDesktopRehydrated(
    accountId: string,
    opGen: number,
    handoff: DesktopSyncResumeState,
  ): Promise<void> {
    const existing = this.desktopRehydrating
    if (existing && existing.generation === opGen && existing.accountId === accountId) {
      return existing.promise
    }
    const promise = this.rehydrateFromDesktopResume(accountId, opGen, handoff)
    const entry = { generation: opGen, accountId, promise }
    this.desktopRehydrating = entry
    return promise.finally(() => {
      if (this.desktopRehydrating === entry) this.desktopRehydrating = undefined
    })
  }

  private async rehydrateFromDesktopResume(
    accountId: string,
    opGen: number,
    handoff: DesktopSyncResumeState,
  ): Promise<void> {
    this.assertAlive(opGen, accountId)
    await this.checkPathsReadOnly(accountId)
    this.assertAlive(opGen, accountId)

    const meta = await this.inspectLocalMetaReadOnly(accountId)
    this.assertAlive(opGen, accountId)
    if (handoff.backupCount !== undefined) {
      if (meta.kind !== 'ok' || meta.backups.length !== handoff.backupCount) {
        this.desktopResume = undefined
        this.hasValidRevision = false
        this.lastRevisionCloud = false
        this.lastRevisionAccountId = null
        this.lastRevisionBackups = []
        throw new PreviewError('conflict')
      }
    }
    const backups = meta.kind === 'ok' ? meta.backups : []

    const inspectedKey = await this.inspectKeyReadOnly(accountId)
    this.assertAlive(opGen, accountId)
    let savedPrefs: SyncPreferences | undefined
    let deviceId: string | null = null
    if (inspectedKey.kind === 'present') {
      inspectedKey.masterKey.fill(0)
      if (this.binding?.accountId !== accountId) {
        savedPrefs = await readSyncPreferences(
          this.preferencesFile(accountId),
          this.cipher,
          accountId,
        )
        this.assertAlive(opGen, accountId)
        if (savedPrefs && savedPrefs.enabled && savedPrefs.relayPush) {
          deviceId = await this.resolveDeviceId(accountId, opGen)
          this.assertAlive(opGen, accountId)
        }
      }
    }

    this.assertAlive(opGen, accountId)
    this.desktopResume = undefined
    this.hasValidRevision = true
    this.lastRevisionCloud = true
    this.lastRevisionAccountId = accountId
    this.lastRevisionBackups = backups
    if (savedPrefs && this.binding?.accountId !== accountId) {
      if (!savedPrefs.enabled || !savedPrefs.relayPush || deviceId) {
        this.activate(accountId, opGen, savedPrefs, deviceId)
      }
    }
  }

  /** Reinstall an explicitly approved listener without polling or uploading at startup. */
  async resume(): Promise<void> {
    const accountId = normalizeAccountId(this.deps.accountId())
    if (!accountId || !this.deps.cloud() || this.closed || this.activeOperation || this.binding)
      return
    const opGen = this.generation
    await checkDirectoryChain(this.deps.profile, [
      this.syncDir(),
      this.accountsRootDir(),
      this.accountDataDir(accountId),
    ])
    if (!(await checkProfileEntry(this.deps.profile, this.preferencesFile(accountId), false)))
      return
    if (!this.isAlive(opGen, accountId) || this.activeOperation || this.binding) return
    const handoff = this.desktopResume
    if (
      handoff &&
      handoff.revision === this.revision &&
      handoff.cloud === true &&
      handoff.accountHash === accountDirHash(accountId)
    ) {
      try {
        await this.ensureDesktopRehydrated(accountId, opGen, handoff)
      } catch (error) {
        if (!this.isAlive(opGen, accountId)) return
        if (!(error instanceof PreviewError && error.code === 'conflict')) throw error
      }
    }
    if (!this.isAlive(opGen, accountId) || this.activeOperation || this.binding) return
    const snapshot = await this.handleStatus()
    if (snapshot.state !== 'ready' && this.isAlive(opGen, accountId)) {
      this.publishSnapshot(snapshot)
    }
  }

  private async configure(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
    preferences: SyncPreferences,
  ): Promise<WireSyncSnapshot> {
    const previous =
      this.binding?.accountId === accountId ? this.binding.preferences : defaultSyncPreferences
    if (
      collections.some(
        (c) =>
          preferences.collections?.[c] &&
          !previous.collections?.[c] &&
          !this.deps.workspace?.supported.includes(c),
      )
    )
      throw new PreviewError('operation_restricted')
    if (preferences.relayPush && !previous.relayPush && !this.deps.relay)
      throw new PreviewError('operation_restricted')
    const retryBots =
      previous.enabled &&
      preferences.enabled &&
      previous.collections?.botPersonasBackupOnly &&
      preferences.collections?.botPersonas &&
      !preferences.collections.botPersonasBackupOnly
    if (retryBots && (this.lastClientReview || this.workspaceReview?.review.pending))
      throw new PreviewError('conflict')
    let meta: LocalMetaInspection | LocalMetaCorrupt
    let deviceId: string | null = null
    try {
      await this.checkPathsReadOnly(accountId)
      const key = await this.inspectKeyReadOnly(accountId)
      if (key.kind !== 'present') return this.handleStatus()
      key.masterKey.fill(0)
      meta = await this.inspectLocalMetaReadOnly(accountId)
      if (meta.kind !== 'ok') {
        this.stopListening()
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: true,
          problem: meta.problem,
        })
      }
      if (preferences.enabled && preferences.relayPush) {
        deviceId = await this.resolveDeviceId(accountId, opGen)
        if (!deviceId) throw new InternalSyncError('storage')
      }
      await ensurePrivateDir(this.deps.profile, this.accountsRootDir())
      await ensurePrivateDir(this.deps.profile, this.accountDataDir(accountId))
      const file = this.preferencesFile(accountId)
      this.assertAlive(opGen, accountId)
      await saveSyncPreferences(file, this.cipher, accountId, preferences, async () => {
        await this.checkPathsReadOnly(accountId)
        this.assertAlive(opGen, accountId)
      })
      this.workspaceReview = undefined
      this.activate(accountId, opGen, preferences, deviceId)
    } catch (error) {
      this.assertAlive(opGen, accountId)
      const problem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, { state: 'error', hasKey: true, problem })
    }
    if (retryBots) {
      return this.syncBotPersonas(accountId, opGen, op, preferences)
    }
    if (
      preferences.enabled &&
      !previous.enabled &&
      (preferences.settings || preferences.clientPrefs || preferences.collections)
    ) {
      return this.executeSyncNow(
        accountId,
        opGen,
        op,
        selectedKeys(configuredExtras(preferences), preferences),
      )
    }
    if (preferences.enabled && this.hasSelectedSyncScope(preferences)) {
      this.auto?.localChanged()
    }
    return this.issueSnapshot(opGen, accountId, true, {
      state: 'ready',
      hasKey: true,
      meta,
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
      ...(this.lastClientReview && preferences.clientPrefs
        ? ({ state: 'error', problem: 'conflict', review: this.lastClientReview } as const)
        : {}),
    })
  }

  private syncBotPersonas(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
    preferences: SyncPreferences,
  ): Promise<WireSyncSnapshot> {
    this.assertAlive(opGen, accountId)
    if (
      this.binding?.accountId !== accountId ||
      this.binding.preferences !== preferences ||
      !preferences.enabled ||
      !preferences.collections?.botPersonas
    )
      throw new PreviewError('conflict')
    // An explicit Bot action never widens a run to other selected domains.
    const choices: SyncPreferences = {
      ...defaultSyncPreferences,
      enabled: true,
      settings: false,
      collections: {
        botPersonas: true,
        ...(preferences.collections.botPersonasBackupOnly ? { botPersonasBackupOnly: true } : {}),
      },
    }
    return this.executeSyncNow(
      accountId,
      opGen,
      op,
      selectedKeys(configuredExtras(choices), choices),
    )
  }

  private async handleStatus(): Promise<WireSyncSnapshot> {
    const opGen = this.generation
    if (!this.deps.cloud()) {
      return this.issueSnapshot(opGen, null, false, {
        state: 'cloud-off',
        hasKey: false,
      })
    }
    try {
      await this.deps.ready()
    } catch (error) {
      if (!this.isAlive(opGen)) throw new PreviewError('operation_restricted')
      const problem = classifyBackendError(error)
      if (problem === 'account') {
        return this.issueSnapshot(opGen, null, this.deps.cloud(), {
          state: 'signed-out',
          hasKey: false,
          problem: 'account',
        })
      }
      return this.issueSnapshot(opGen, null, this.deps.cloud(), {
        state: 'error',
        hasKey: false,
        problem: problem === 'permissions' ? 'permissions' : 'storage',
      })
    }
    if (!this.isAlive(opGen)) throw new PreviewError('operation_restricted')

    if (!this.deps.cloud()) {
      return this.issueSnapshot(opGen, null, false, {
        state: 'cloud-off',
        hasKey: false,
      })
    }

    const accountId = normalizeAccountId(this.deps.accountId())
    if (!accountId) {
      return this.issueSnapshot(opGen, null, true, {
        state: 'signed-out',
        hasKey: false,
      })
    }

    if (!(await isCipherReady(this.cipher))) {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'unavailable',
        hasKey: false,
      })
    }
    if (!this.isAlive(opGen, accountId)) throw new PreviewError('operation_restricted')

    let inspectedKey: KeyInspection
    let meta: LocalMetaInspection | LocalMetaCorrupt
    try {
      await this.checkPathsReadOnly(accountId)
      inspectedKey = await this.inspectKeyReadOnly(accountId)
      meta = await this.inspectLocalMetaReadOnly(accountId)
    } catch (error) {
      if (error instanceof CipherUnavailableError) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'unavailable',
          hasKey: false,
        })
      }
      const problem: WireSyncProblem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        problem,
      })
    }

    const hasKey = inspectedKey.kind === 'present'
    if (inspectedKey.kind === 'present') {
      inspectedKey.masterKey.fill(0)
    }
    if (!this.isAlive(opGen, accountId)) throw new PreviewError('operation_restricted')

    if (inspectedKey.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...(meta.kind === 'ok'
          ? {
              ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
              meta,
            }
          : {}),
        problem: inspectedKey.problem,
      })
    }

    if (meta.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey,
        problem: meta.problem,
      })
    }

    if (hasKey && !this.activeOperation && this.binding?.accountId !== accountId) {
      try {
        const saved = await readSyncPreferences(
          this.preferencesFile(accountId),
          this.cipher,
          accountId,
        )
        if (saved) {
          const deviceId =
            saved.enabled && saved.relayPush ? await this.resolveDeviceId(accountId, opGen) : null
          if (saved.enabled && saved.relayPush && !deviceId) throw new InternalSyncError('storage')
          if (!this.activeOperation && this.binding?.accountId !== accountId)
            this.activate(accountId, opGen, saved, deviceId)
        }
      } catch (error) {
        if (!this.isAlive(opGen, accountId)) throw new PreviewError('operation_restricted')
        const problem = isPermissionErrno(error) ? 'permissions' : 'storage'
        return this.issueSnapshot(opGen, accountId, true, { state: 'error', hasKey, meta, problem })
      }
    }

    return this.issueSnapshot(opGen, accountId, true, {
      state: hasKey ? 'ready' : 'no-key',
      meta,
      hasKey,
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
    })
  }

  private async runMutation(
    req: Exclude<ParsedRequest, { action: 'syncStatus' }>,
  ): Promise<WireSyncSnapshot> {
    if (this.activeOperation) {
      throw new PreviewError('session_busy')
    }
    const currentCloud = this.deps.cloud()
    const currentAccount = normalizeAccountId(this.deps.accountId())
    const handoff = this.desktopResume
    const matchesDesktopResume =
      handoff !== undefined &&
      handoff.revision === this.revision &&
      req.revision === handoff.revision &&
      handoff.cloud === currentCloud &&
      handoff.accountHash ===
        (currentCloud && currentAccount ? accountDirHash(currentAccount) : null)
    const matchesLiveRevision =
      handoff === undefined &&
      this.hasValidRevision &&
      this.revision !== 0 &&
      req.revision === this.revision &&
      this.lastRevisionCloud === currentCloud &&
      this.lastRevisionAccountId === currentAccount
    if (!matchesDesktopResume && !matchesLiveRevision) {
      throw new PreviewError('conflict')
    }

    const opGen = this.generation
    const abort = new AbortController()
    const op: ActiveOperation = { generation: opGen, accountId: currentAccount, abort }
    this.activeOperation = op
    const done = Promise.withResolvers<void>()
    this.registerDraining(currentAccount, done.promise)

    try {
      if (!this.deps.cloud()) {
        return this.issueSnapshot(opGen, null, false, {
          state: 'cloud-off',
          hasKey: false,
        })
      }
      try {
        await this.deps.ready()
      } catch (error) {
        if (!this.isAlive(opGen)) throw new PreviewError('operation_restricted')
        const problem = classifyBackendError(error)
        if (problem === 'account') {
          return this.issueSnapshot(opGen, null, this.deps.cloud(), {
            state: 'signed-out',
            hasKey: false,
            problem: 'account',
          })
        }
        return this.issueSnapshot(opGen, null, this.deps.cloud(), {
          state: 'error',
          hasKey: false,
          problem: problem === 'permissions' ? 'permissions' : 'storage',
        })
      }
      this.assertAlive(opGen)

      if (!this.deps.cloud()) {
        return this.issueSnapshot(opGen, null, false, {
          state: 'cloud-off',
          hasKey: false,
        })
      }

      const accountId = normalizeAccountId(this.deps.accountId())
      if (!accountId) {
        return this.issueSnapshot(opGen, null, true, {
          state: 'signed-out',
          hasKey: false,
          problem: 'account',
        })
      }
      if (currentAccount !== null && accountId !== currentAccount) {
        throw new PreviewError('conflict')
      }
      if (currentAccount === null) {
        this.registerDraining(accountId, done.promise)
      }
      op.accountId = accountId

      if (!(await isCipherReady(this.cipher))) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'unavailable',
          hasKey: false,
        })
      }

      await this.waitForDrainingAccount(accountId, opGen, done.promise)

      if (matchesDesktopResume) {
        if (handoff.accountHash !== accountDirHash(accountId)) {
          throw new PreviewError('conflict')
        }
        await this.ensureDesktopRehydrated(accountId, opGen, handoff)
      }

      if (req.action !== 'syncHandoff') this.outgoing = undefined
      switch (req.action) {
        case 'syncHandoff':
          return await this.transferKey(accountId, opGen, op, req.choice, req.index)
        case 'syncResetReview':
        case 'syncResetVault':
          return await this.executeReset(accountId, opGen, op, req)
        case 'syncConfigure':
          return await this.configure(accountId, opGen, op, req.preferences)
        case 'syncEnableFresh': {
          if (
            currentAccount !== accountId ||
            (req.starter.themes && !this.deps.workspace?.supported.includes('themes'))
          )
            throw new PreviewError('operation_restricted')
          await this.checkPathsReadOnly(accountId)
          const previous = await readSyncPreferences(
            this.preferencesFile(accountId),
            this.cipher,
            accountId,
          )
          this.assertAlive(opGen, accountId)
          if (this.revision !== req.revision) throw new PreviewError('conflict')
          const initialRelayPush = !!this.deps.relay && this.deps.initialRelayPush?.() === true
          const created = await this.executeCreate(accountId, opGen, op, true)
          if (created.state !== 'ready' || !created.hasKey || created.problem) return created
          await op.manager?.dispose()
          op.manager = undefined
          this.assertAlive(opGen, accountId)
          if (!op.fresh || this.revision !== created.revision) throw new PreviewError('conflict')
          return await this.configure(
            accountId,
            opGen,
            op,
            freshPreferences(req.starter, initialRelayPush, previous),
          )
        }
        case 'syncCreate':
          return await this.executeCreate(accountId, opGen, op)
        case 'syncCopy':
          return await this.executeCopy(accountId, opGen, op)
        case 'syncRestore':
          return await this.executeRestore(accountId, req.recoveryCode, opGen, op)
        case 'syncReview': {
          const pending = this.workspaceReview
          if (
            !pending ||
            pending.accountId !== accountId ||
            (!pending.review.pending && req.response.choice !== 'takeover')
          )
            throw new PreviewError('conflict')
          if (
            req.response.choice === 'takeover' &&
            (pending.review.pending ||
              this.lastClientReview ||
              !this.binding?.preferences.enabled ||
              !this.binding.preferences.collections?.botPersonas)
          )
            throw new PreviewError('conflict')
          if (req.response.choice === 'cancel') {
            if (!pending.review.summary.changes) throw new PreviewError('conflict')
            this.workspaceReview = undefined
            return await this.handleStatus()
          }
          if (req.response.choice === 'apply') pending.review.accept()
          else if (pending.review.summary.changes) throw new PreviewError('conflict')
          return await this.executeSyncNow(
            accountId,
            opGen,
            op,
            { ...pending.selection, review: pending.review, response: req.response },
            pending.backup,
          )
        }
        case 'syncNow': {
          const selection = selectedKeys(
            req.extras,
            this.binding?.accountId === accountId ? this.binding.preferences : undefined,
          )
          if (
            selection.decision &&
            (!this.lastClientReview ||
              !!this.lastClientReview.conflict.clientOnly === selection.desktop ||
              this.lastClientReview.conflict.usage !== selection.fields.has('usage.tokenUnit'))
          )
            throw new PreviewError('conflict')
          return await this.executeSyncNow(accountId, opGen, op, selection)
        }
        case 'syncRollback': {
          const requested = this.lastRevisionBackups[req.backup]
          if (!requested) throw new PreviewError('conflict')
          return await this.executeSyncNow(
            accountId,
            opGen,
            op,
            selectedKeys(
              req.extras,
              this.binding?.accountId === accountId ? this.binding.preferences : undefined,
            ),
            requested,
          )
        }
        default: {
          const exhaustive: never = req
          void exhaustive
          throw new PreviewError('invalid_request')
        }
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      if (error instanceof SyncCancelledError || !this.isAlive(opGen)) {
        throw new PreviewError('operation_restricted')
      }
      if (error instanceof CipherUnavailableError) {
        return this.issueSnapshot(opGen, op.accountId, this.deps.cloud(), {
          state: 'unavailable',
          hasKey: false,
        })
      }
      throw new PreviewError('request_failed')
    } finally {
      if (op.manager) {
        await op.manager.dispose().catch(() => {})
        op.manager = undefined
      }
      if (this.activeOperation === op) {
        this.activeOperation = null
      }
      done.resolve()
      if (!this.activeOperation && this.pendingPeer) {
        const run = this.pendingPeer
        this.pendingPeer = undefined
        run()
      }
    }
  }

  private async resetScope(
    accountId: string,
    opGen: number,
    deviceId: string,
    backend: SyncStorageBackend,
  ): Promise<ResetScope> {
    this.assertAlive(opGen, accountId)
    await this.checkPathsReadOnly(accountId)
    const file = this.keyFilePath(accountId)
    const info = await lstat(file, { bigint: true })
    if (!info.isFile() || info.isSymbolicLink() || info.nlink !== 1n)
      throw new PreviewError('operation_restricted')
    this.assertAlive(opGen, accountId)
    return {
      accountId,
      generation: opGen,
      deviceId,
      backendId: backend.id,
      localKey: [info.dev, info.ino, info.size, info.mtimeNs, info.ctimeNs].join('/'),
    }
  }

  private async executeReset(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
    request: Extract<ParsedRequest, { action: 'syncResetReview' | 'syncResetVault' }>,
  ): Promise<WireSyncSnapshot> {
    const review = this.vaultReset
    const ticket = request.action === 'syncResetVault' ? review.take(request.revision) : null
    const binding = this.binding?.accountId === accountId ? this.binding : undefined
    const current = () => {
      this.assertAlive(opGen, accountId)
      if (this.revision !== request.revision) throw new PreviewError('conflict')
    }
    const telemetry: RunTelemetry = {
      cancelled: false,
      applyError: null,
      storageError: null,
      backendFailure: null,
      unresolvedPutFailures: new Map(),
    }
    let sent = false
    let completed = false
    let paused = false
    try {
      const deviceId = await this.resolveDeviceId(accountId, opGen)
      if (!deviceId) throw new InternalSyncError('storage')
      const backend = this.deps.backend(deviceId, accountId, op.abort.signal)
      const checked = this.createGuardedBackend(
        backend,
        accountId,
        opGen,
        op.abort.signal,
        telemetry,
      )
      await this.checkPathsReadOnly(accountId)
      const key = await this.inspectKeyReadOnly(accountId)
      if (key.kind === 'missing') throw new PreviewError('operation_restricted')
      if (key.kind !== 'present') throw new InternalSyncError(key.problem)
      key.masterKey.fill(0)
      const readScope = () => this.resetScope(accountId, opGen, deviceId, backend)
      const scope = await readScope()
      const meta = await this.inspectLocalMetaReadOnly(accountId)
      if (meta.kind !== 'ok') throw new InternalSyncError(meta.problem)
      const file = this.preferencesFile(accountId)
      const saved = await readSyncPreferences(file, this.cipher, accountId)
      if (
        (saved && binding && !isDeepStrictEqual(saved, binding.preferences)) ||
        (!saved && binding)
      )
        throw new PreviewError('conflict')
      current()
      const status = await checked.status()
      current()
      if (!ticket) {
        const snapshot = this.issueSnapshot(opGen, accountId, true, {
          state: 'ready',
          hasKey: true,
          resetReview: true,
          meta: {
            ...meta,
            usedBytes: status.usedBytes,
            quotaBytes: status.quotaBytes ?? undefined,
          },
          lastSyncAt: meta.lastSyncAt,
        })
        review.review(backend, scope, status, snapshot.revision, this.now())
        return snapshot
      }

      review.check(ticket, scope, status, this.now())
      // Persist the pause before submitting: a lost response must never
      // restart the listener or repopulate the vault on the next launch.
      const basePreferences = saved ?? {
        ...defaultSyncPreferences,
        relayPush: !!this.deps.relay && this.deps.initialRelayPush?.() === true,
        autoTrustHandoff: true,
        executableGate: false,
      }
      const disabled = { ...basePreferences, enabled: false }
      await saveSyncPreferences(file, this.cipher, accountId, disabled, async () => {
        const scopeBeforeWrite = await readScope()
        current()
        review.check(ticket, scopeBeforeWrite, status, this.now())
      })
      paused = true
      this.assertAlive(opGen, accountId)
      this.activate(accountId, opGen, disabled, null)
      this.lastClientReview = undefined
      this.workspaceReview = undefined
      this.handoffPeers = []
      this.outgoing = undefined
      current()

      const manager = this.createManager(
        accountId,
        deviceId,
        opGen,
        op.abort.signal,
        {
          ...checked,
          reset: async () => {
            const currentDevice = await this.resolveDeviceId(accountId, opGen)
            if (currentDevice !== deviceId) throw new PreviewError('conflict')
            const currentScope = await readScope()
            const remote = await checked.status()
            current()
            const result = await review.submit(
              ticket,
              backend,
              currentScope,
              remote,
              this.now(),
              () => {
                sent = true
              },
            )
            if (
              !Number.isSafeInteger(result.vaultGeneration) ||
              result.vaultGeneration <= remote.vaultGeneration ||
              result.usedBytes !== 0
            )
              throw new PreviewError('request_failed')
            completed = true
            this.assertAlive(opGen, accountId)
            return result
          },
        },
        telemetry,
      )
      op.manager = manager
      await manager.resetVault({ rotateKey: false })

      // Only the key belonging to this reviewed storage account can go.
      // Never remove a replacement key created while the POST was in flight.
      const after = await readScope()
      if (after.localKey !== scope.localKey || after.backendId !== scope.backendId)
        throw new PreviewError('conflict')
      this.assertAlive(opGen, accountId)
      const store = new SafeStorageSyncKeyStore(
        this.syncDir(),
        createStrictIdentityCipher(this.cipher),
      )
      await store.deleteKey(accountId)
      this.assertAlive(opGen, accountId)
      if (await checkProfileEntry(this.deps.profile, this.keyFilePath(accountId), false))
        throw new PreviewError('conflict')
      this.assertAlive(opGen, accountId)
      this.acceptNextGenerationReset = false
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'no-key',
        hasKey: false,
        resetCompleted: true,
      })
    } catch (error) {
      this.assertAlive(opGen, accountId)
      if (!paused && error instanceof PreviewError) throw error
      const problem: WireSyncProblem = completed
        ? 'reset-local'
        : sent
          ? 'reset-unknown'
          : paused
            ? 'reset-cancelled'
            : (telemetry.backendFailure ??
              (error instanceof InternalSyncError
                ? error.problem
                : isPermissionErrno(error)
                  ? 'permissions'
                  : 'storage'))
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        problem,
      })
    } finally {
      if (ticket) review.clear()
    }
  }

  private async readMetaSnapshotFields(
    accountId: string,
  ): Promise<{ lastSyncAt?: number; meta?: LocalMetaInspection }> {
    const meta = await this.inspectLocalMetaReadOnly(accountId).catch(() => null)
    if (!meta || meta.kind !== 'ok') return {}
    return {
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
      meta,
    }
  }

  private async executeCreate(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
    fresh = false,
  ): Promise<WireSyncSnapshot> {
    let inspectedKey: KeyInspection
    let meta: LocalMetaInspection | LocalMetaCorrupt
    try {
      await this.checkPathsReadOnly(accountId)
      inspectedKey = await this.inspectKeyReadOnly(accountId)
      meta = await this.inspectLocalMetaReadOnly(accountId)
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      const problem: WireSyncProblem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        problem,
      })
    }

    const metaFields =
      meta.kind === 'ok'
        ? {
            ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
            meta,
          }
        : {}

    if (inspectedKey.kind === 'present') {
      inspectedKey.masterKey.fill(0)
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...metaFields,
        problem: 'key',
      })
    }
    if (inspectedKey.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem: inspectedKey.problem,
      })
    }
    if (meta.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        problem: meta.problem,
      })
    }

    const deviceId = await this.resolveDeviceId(accountId, opGen)
    if (!deviceId) {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem: 'storage',
      })
    }

    const telemetry: RunTelemetry = {
      cancelled: false,
      applyError: null,
      storageError: null,
      backendFailure: null,
      unresolvedPutFailures: new Map(),
    }
    let guardedBackend: SyncStorageBackend
    try {
      const rawBackend = this.deps.backend(deviceId, accountId, op.abort.signal)
      guardedBackend = this.createGuardedBackend(
        rawBackend,
        accountId,
        opGen,
        op.abort.signal,
        telemetry,
      )
      const remoteStatus = await guardedBackend.status()
      this.assertAlive(opGen, accountId)
      if (remoteStatus.proRequired) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: false,
          ...metaFields,
          problem: 'permissions',
        })
      }
      if (
        (typeof remoteStatus.itemCount === 'number' && remoteStatus.itemCount > 0) ||
        (typeof remoteStatus.usedBytes === 'number' && remoteStatus.usedBytes > 0)
      ) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: false,
          ...metaFields,
          problem: 'vault-not-empty',
        })
      }

      const listed = await guardedBackend.list({ since: 0, includeDeleted: false })
      this.assertAlive(opGen, accountId)
      if (fresh) {
        op.fresh = {
          backendId: guardedBackend.id,
          deviceId,
          vaultGeneration: remoteStatus.vaultGeneration,
          cursor: remoteStatus.cursor,
        }
        if (
          !sameEmptyVault(op.fresh, guardedBackend, deviceId, remoteStatus) ||
          listed.vaultGeneration !== remoteStatus.vaultGeneration
        )
          throw new InternalSyncError('generation')
      }
      if (listed.items.some((item) => !item.deleted)) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: false,
          ...metaFields,
          problem: 'vault-not-empty',
        })
      }
    } catch (error) {
      if (
        telemetry.cancelled ||
        error instanceof SyncCancelledError ||
        !this.isAlive(opGen, accountId)
      ) {
        throw new SyncCancelledError()
      }
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem: telemetry.backendFailure ?? classifyBackendError(error, op.abort.signal),
      })
    }

    // Re-check local key absence and cipher availability right before writing.
    this.assertAlive(opGen, accountId)
    if (!(await isCipherReady(this.cipher))) {
      throw new CipherUnavailableError()
    }
    try {
      const recheck = await this.inspectKeyReadOnly(accountId)
      if (recheck.kind === 'present') {
        recheck.masterKey.fill(0)
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: true,
          ...metaFields,
          problem: 'key',
        })
      }
      if (recheck.kind === 'corrupt') {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: false,
          ...metaFields,
          problem: recheck.problem,
        })
      }

      const manager = this.createManager(
        accountId,
        deviceId,
        opGen,
        op.abort.signal,
        guardedBackend,
        telemetry,
      )
      op.manager = manager
      if (op.fresh) {
        const selected = this.deps.backend(deviceId, accountId, op.abort.signal)
        const current = await guardedBackend.status()
        this.assertAlive(opGen, accountId)
        if (
          !sameEmptyVault(op.fresh, selected, deviceId, current) ||
          (await this.resolveDeviceId(accountId, opGen)) !== deviceId
        )
          throw new InternalSyncError('generation')
      }
      await ensurePrivateDir(this.deps.profile, this.syncDir())
      await manager.initializeNewKey()
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      if (error instanceof SyncCancelledError || !this.isAlive(opGen, accountId)) {
        throw new SyncCancelledError()
      }
      const problem: WireSyncProblem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem,
      })
    }

    this.assertAlive(opGen, accountId)
    return this.issueSnapshot(opGen, accountId, true, {
      state: 'ready',
      hasKey: true,
      ...metaFields,
    })
  }

  private async executeCopy(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
  ): Promise<WireSyncSnapshot> {
    let inspectedKey: KeyInspection
    let meta: LocalMetaInspection | LocalMetaCorrupt
    try {
      await this.checkPathsReadOnly(accountId)
      inspectedKey = await this.inspectKeyReadOnly(accountId)
      meta = await this.inspectLocalMetaReadOnly(accountId)
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      const problem: WireSyncProblem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        problem,
      })
    }

    const metaFields =
      meta.kind === 'ok'
        ? {
            ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
            meta,
          }
        : {}

    if (inspectedKey.kind === 'missing') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'no-key',
        hasKey: false,
        ...metaFields,
        problem: 'key',
      })
    }
    if (inspectedKey.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem: inspectedKey.problem,
      })
    }

    let recoveryCode: string
    try {
      recoveryCode = encodeRecoveryCode(inspectedKey.masterKey)
    } finally {
      inspectedKey.masterKey.fill(0)
    }

    this.assertAlive(opGen, accountId)
    try {
      await this.deps.copyRecoveryCode(recoveryCode, op.abort.signal)
    } catch {
      if (op.abort.signal.aborted || !this.isAlive(opGen, accountId)) {
        throw new SyncCancelledError()
      }
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...metaFields,
        problem: 'clipboard',
      })
    }

    this.assertAlive(opGen, accountId)
    return this.issueSnapshot(opGen, accountId, true, {
      state: 'ready',
      hasKey: true,
      ...metaFields,
      copied: true,
    })
  }

  private finishTransfer(status: 'failed' | 'completed') {
    if (this.outgoing) this.outgoing.status = status
  }

  private async transferKey(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
    choice: HandoffChoice,
    index: number,
  ): Promise<WireSyncSnapshot> {
    const transport = this.deps.relay?.handoff
    if (!transport) throw new PreviewError('operation_restricted')
    if (choice !== 'request') {
      transport.answer(accountId, choice === 'approve')
      return this.handleStatus()
    }
    const peer = this.handoffPeers[index]
    if (!peer) throw new PreviewError('conflict')
    const replacingProblem =
      this.lastProblem === 'key' || this.lastProblem === 'generation' ? this.lastProblem : null
    const replacing = replacingProblem !== null
    const active = () =>
      this.isAlive(opGen, accountId) && this.activeOperation === op && !op.abort.signal.aborted
    const ensureEligible = async () => {
      await this.checkPathsReadOnly(accountId)
      const old = await this.inspectKeyReadOnly(accountId)
      if (old.kind === 'present') old.masterKey.fill(0)
      if ((old.kind !== 'missing' && !(replacing && old.kind === 'present')) || !active())
        throw new PreviewError('conflict')
    }
    await ensureEligible()
    const deviceId = await this.resolveDeviceId(accountId, opGen)
    if (!deviceId) throw new PreviewError('request_failed')
    this.outgoing = undefined
    let key: Uint8Array | undefined
    let phase: WireSyncProblem = replacingProblem ?? 'key'
    try {
      key = await transport.request(
        peer,
        accountId,
        deviceId,
        op.abort.signal,
        active,
        (details) => {
          this.outgoing = details
          this.publishSnapshot(
            this.issueSnapshot(opGen, accountId, true, {
              state: replacing ? 'error' : 'no-key',
              hasKey: replacing,
              ...(replacingProblem ? { problem: replacingProblem } : {}),
            }),
          )
        },
      )
      await ensureEligible()
      if (!transport.peers().some((p) => p.id === peer.id && p.generation === peer.generation))
        throw new PreviewError('conflict')
      phase = 'storage'
      await this.createGuardedKeyStore(accountId, opGen).saveKey(accountId, key)
      if (replacing) {
        await rm(join(this.accountDataDir(accountId), 'state.json'), { force: true })
        this.workspaceReview = undefined
        this.lastClientReview = undefined
        this.acceptNextGenerationReset = true
      }
      this.assertAlive(opGen, accountId)
    } catch (error) {
      this.assertAlive(opGen, accountId)
      this.finishTransfer('failed')
      if (error instanceof PreviewError && error.code === 'conflict') return this.handleStatus()
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: replacing,
        problem: phase,
      })
    } finally {
      key?.fill(0)
    }
    this.finishTransfer('completed')
    return this.handleStatus()
  }

  private async executeRestore(
    accountId: string,
    recoveryCode: string,
    opGen: number,
    op: ActiveOperation,
  ): Promise<WireSyncSnapshot> {
    let inspectedKey: KeyInspection
    let meta: LocalMetaInspection | LocalMetaCorrupt
    try {
      await this.checkPathsReadOnly(accountId)
      inspectedKey = await this.inspectKeyReadOnly(accountId)
      meta = await this.inspectLocalMetaReadOnly(accountId)
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      const problem: WireSyncProblem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        problem,
      })
    }

    const metaFields =
      meta.kind === 'ok'
        ? {
            ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
            meta,
          }
        : {}

    const replacing =
      inspectedKey.kind === 'present' &&
      (this.lastProblem === 'key' || this.lastProblem === 'generation')
    if (inspectedKey.kind === 'present') {
      inspectedKey.masterKey.fill(0)
      if (!replacing) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: true,
          ...metaFields,
          problem: 'key',
        })
      }
    }
    if (inspectedKey.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem: inspectedKey.problem,
      })
    }
    if (meta.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: replacing,
        problem: meta.problem,
      })
    }

    let candidateMasterKey: Uint8Array
    try {
      candidateMasterKey = decodeRecoveryCode(recoveryCode)
    } catch {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: replacing,
        ...metaFields,
        problem: 'key',
      })
    }

    try {
      const deviceId = await this.resolveDeviceId(accountId, opGen)
      if (!deviceId) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: replacing,
          ...metaFields,
          problem: 'storage',
        })
      }

      const telemetry: RunTelemetry = {
        cancelled: false,
        applyError: null,
        storageError: null,
        backendFailure: null,
        unresolvedPutFailures: new Map(),
      }
      // Cryptographically confirm the recovery code against at least one active
      // encrypted object in this account's remote vault before persisting.
      let guardedBackend: SyncStorageBackend
      let verified = false
      try {
        const rawBackend = this.deps.backend(deviceId, accountId, op.abort.signal)
        guardedBackend = this.createGuardedBackend(
          rawBackend,
          accountId,
          opGen,
          op.abort.signal,
          telemetry,
        )
        const remoteStatus = await guardedBackend.status()
        this.assertAlive(opGen, accountId)
        if (remoteStatus.proRequired) {
          return this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: replacing,
            ...metaFields,
            problem: 'permissions',
          })
        }

        const listed = await guardedBackend.list({ since: 0, includeDeleted: false })
        this.assertAlive(opGen, accountId)
        const candidates = sortVerificationCandidates(listed.items)
        if (candidates.length === 0) {
          return this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: replacing,
            ...metaFields,
            problem: 'key',
          })
        }

        let attempts = 0
        for (const item of candidates) {
          if (attempts >= MAX_VERIFY_CANDIDATES) break
          attempts += 1
          const fetched = await guardedBackend.get(item.domain, item.itemId)
          this.assertAlive(opGen, accountId)
          if (!fetched || fetched.deleted) continue
          const payload = decryptSyncJson({
            masterKey: candidateMasterKey,
            accountId,
            domain: item.domain,
            schemaVersion: fetched.schemaVersion,
            itemId: item.itemId,
            ciphertext: fetched.ciphertext,
          })
          if (!isValidDecryptedVaultPayload(item.domain, payload)) {
            return this.issueSnapshot(opGen, accountId, true, {
              state: 'error',
              hasKey: replacing,
              ...metaFields,
              problem: 'key',
            })
          }
          verified = true
          break
        }
      } catch (error) {
        if (
          telemetry.cancelled ||
          error instanceof SyncCancelledError ||
          !this.isAlive(opGen, accountId)
        ) {
          throw new SyncCancelledError()
        }
        if (error instanceof SyncCryptoError) {
          return this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: replacing,
            ...metaFields,
            problem: 'key',
          })
        }
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: replacing,
          ...metaFields,
          problem: telemetry.backendFailure ?? classifyBackendError(error, op.abort.signal),
        })
      }

      if (!verified) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: replacing,
          ...metaFields,
          problem: 'key',
        })
      }

      // Re-check local state right before persisting the verified key.
      this.assertAlive(opGen, accountId)
      if (!(await isCipherReady(this.cipher))) {
        throw new CipherUnavailableError()
      }
      try {
        const recheck = await this.inspectKeyReadOnly(accountId)
        if (recheck.kind === 'present') {
          recheck.masterKey.fill(0)
          if (!replacing) {
            return this.issueSnapshot(opGen, accountId, true, {
              state: 'error',
              hasKey: true,
              ...metaFields,
              problem: 'key',
            })
          }
        }
        if (recheck.kind === 'corrupt') {
          return this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: false,
            ...metaFields,
            problem: recheck.problem,
          })
        }

        const manager = this.createManager(
          accountId,
          deviceId,
          opGen,
          op.abort.signal,
          guardedBackend,
          telemetry,
        )
        op.manager = manager
        await ensurePrivateDir(this.deps.profile, this.syncDir())
        await manager.importRecoveryCode(recoveryCode)
        if (replacing) {
          this.workspaceReview = undefined
          this.lastClientReview = undefined
          this.acceptNextGenerationReset = true
        }
      } catch (error) {
        if (error instanceof CipherUnavailableError) throw error
        if (error instanceof SyncCancelledError || !this.isAlive(opGen, accountId)) {
          throw new SyncCancelledError()
        }
        const problem: WireSyncProblem =
          error instanceof InternalSyncError
            ? error.problem
            : error instanceof SyncCryptoError
              ? 'key'
              : isPermissionErrno(error)
                ? 'permissions'
                : 'storage'
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: replacing,
          ...metaFields,
          problem,
        })
      }

      this.assertAlive(opGen, accountId)
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'ready',
        hasKey: true,
        ...metaFields,
      })
    } finally {
      candidateMasterKey.fill(0)
    }
  }

  private async rollbackLocalSettings(
    accountId: string,
    opGen: number,
    meta: LocalMetaInspection,
    requested: BackupSummary,
    selection: SyncSelection,
  ): Promise<WireSyncSnapshot> {
    const snapshot = meta.backups.find((entry) => entry.id === requested.id)
    if (
      !snapshot ||
      snapshot.createdAt !== requested.createdAt ||
      snapshot.sizeBytes !== requested.sizeBytes
    ) {
      throw new PreviewError('conflict')
    }
    const summaries = {
      meta,
      hasKey: true,
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
    }
    try {
      // The index is tied to the account and the revision the user reviewed. No backend is
      // requested and no file name, device identity or stored settings go over the UI wire.
      const store = new SyncBackupStore<ExportedSyncItems>(
        join(this.accountDataDir(accountId), 'backups'),
      )
      const saved = await store.readBackup(snapshot.id)
      this.assertAlive(opGen, accountId)
      if (
        !saved ||
        saved.snapshot.createdAt !== snapshot.createdAt ||
        saved.snapshot.sizeBytes !== snapshot.sizeBytes ||
        !Array.isArray(saved.snapshot.domains) ||
        !hasPreferencesDomain(saved.snapshot.domains) ||
        !isPlainObject(saved.state) ||
        !isPlainObject(saved.state.settings)
      ) {
        throw new InternalSyncError('storage')
      }
      const patch =
        selection.desktop &&
        saved.snapshot.domains.some((d) => d === 'settings' || d === 'client-prefs')
          ? buildSafeExternalPatch(saved.state.settings, selection, this.deps.settings.snapshot())
          : {}
      let restoredCollection = false
      if (selection.collections && this.deps.workspace && selection.review) {
        const available = collectionDomains(selection.collections).filter((domain) =>
          saved.snapshot.domains.includes(domain),
        )
        if (available.length) {
          const deviceId = await this.resolveDeviceId(accountId, opGen)
          if (!deviceId) throw new InternalSyncError('storage')
          const restored = { ...selection.collections }
          delete restored.secrets
          const adapter = this.deps.workspace.create(restored, deviceId, () =>
            this.assertAlive(opGen, accountId),
          )
          const before = exportPortableWorkspace(await adapter.readLocalInput(), {
            optionalDomains: optionalChoices(selection.collections),
          })
          const incoming = restoreChanges(saved.state, before, selection.collections, {
            domains: available,
            optionalDomains: saved.snapshot.optionalDomains,
          })
          this.assertAlive(opGen, accountId)
          if (incoming.upserts.length || incoming.deletes.length) {
            const outcome = await adapter.applyRemoteChanges(incoming)
            if (
              [...(outcome?.upserts ?? []), ...(outcome?.deletes ?? [])].some(
                (o) => o.status !== 'applied',
              )
            )
              throw new InternalSyncError('storage')
          }
          restoredCollection = true
        }
      }
      this.assertAlive(opGen, accountId)
      if (Object.keys(patch).length)
        await this.deps.settings.applyExternalPatch(patch, { fromSync: true })
      else if (!restoredCollection) throw new InternalSyncError('storage')
      this.assertAlive(opGen, accountId)
      this.auto?.localChanged()
      return this.issueSnapshot(opGen, accountId, true, {
        ...summaries,
        state: 'ready',
        rolledBack: true,
      })
    } catch (error) {
      this.assertAlive(opGen, accountId)
      return this.issueSnapshot(opGen, accountId, true, {
        ...summaries,
        state: 'error',
        problem: isPermissionErrno(error) ? 'permissions' : 'storage',
      })
    }
  }

  private async resolveClientPreferences(
    manager: ConfigSyncManager,
    accountId: string,
    opGen: number,
    selection: SyncSelection,
  ): Promise<PendingClientReview | 'resolved' | undefined> {
    const pending = (await manager.listConflicts()).find(
      (entry) => entry.domain === 'client-prefs' && entry.itemId === CLIENT_PREFS_ID,
    )
    this.assertAlive(opGen, accountId)
    if (!pending) return undefined
    // Deletion is never inferred from an absent preferences object.
    if (pending.remoteValue == null) throw new PreviewError('conflict')
    const read = () => {
      const snapshot = exportPortableWorkspace({
        settings: pickSafeSyncSettings(this.deps.settings.snapshot(), selection),
      })
      const local = snapshot['client-prefs'][CLIENT_PREFS_ID]
      if (!local) throw new PreviewError('conflict')
      const review = reviewClientConflict(
        pending.id,
        local,
        pending.remoteValue,
        selection.fields.has('usage.tokenUnit'),
        !selection.desktop,
        selection.themeAvailability,
      )
      return { snapshot, local, review }
    }
    const { snapshot, local, review } = read()
    if (review.conflict.fields.length > 0) {
      // Reload the remote side through the normal encrypted sync path before
      // honoring the previous decision. Any changed side requires a new review.
      if (!selection.decision || this.lastClientReview?.fingerprint !== review.fingerprint)
        return review
      if (selection.decision === 'remote') {
        const store = new SyncBackupStore<ExportedSyncItems>(
          join(this.accountDataDir(accountId), 'backups'),
        )
        try {
          await store.createBackup({
            reason: 'pre-client-prefs-resolution',
            domains: ['client-prefs'],
            itemCount: 1,
            state: snapshot,
            now: this.now(),
          })
        } catch (error) {
          throw new InternalSyncError(isPermissionErrno(error) ? 'permissions' : 'storage')
        }
        this.assertAlive(opGen, accountId)
        const current = read()
        if (current.review.fingerprint !== review.fingerprint) {
          // A simultaneous local edit may have made both copies identical.
          // There is then no review to display, and the original consent no
          // longer applies. A fresh sync can reconcile the equal copies.
          if (current.review.conflict.fields.length === 0) throw new PreviewError('conflict')
          return current.review
        }
        await manager.resolveConflict(pending.id, 'remote')
        return 'resolved'
      }
    }
    // Unselected mobile fields, including a theme unavailable in this build,
    // remain unchanged when the reviewed local fields win.
    await manager.resolveConflict(
      pending.id,
      'custom',
      reviewedClientPrefs(local, pending.remoteValue, selection.themeAvailability),
    )
    return 'resolved'
  }

  private async executeSyncNow(
    accountId: string,
    opGen: number,
    op: ActiveOperation,
    selection: SyncSelection,
    backup?: BackupSummary,
  ): Promise<WireSyncSnapshot> {
    let inspectedKey: KeyInspection
    let meta: LocalMetaInspection | LocalMetaCorrupt
    try {
      await this.checkPathsReadOnly(accountId)
      inspectedKey = await this.inspectKeyReadOnly(accountId)
      meta = await this.inspectLocalMetaReadOnly(accountId)
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      const problem: WireSyncProblem =
        error instanceof InternalSyncError
          ? error.problem
          : isPermissionErrno(error)
            ? 'permissions'
            : 'storage'
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        problem,
      })
    }

    if (inspectedKey.kind === 'missing') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'no-key',
        hasKey: false,
        ...(meta.kind === 'ok'
          ? {
              ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
              meta,
            }
          : {}),
        problem: 'key',
      })
    }
    if (inspectedKey.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...(meta.kind === 'ok'
          ? {
              ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
              meta,
            }
          : {}),
        problem: inspectedKey.problem,
      })
    }
    inspectedKey.masterKey.fill(0)

    if (meta.kind === 'corrupt') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        problem: meta.problem,
      })
    }

    const initialMeta = {
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
      meta,
    }
    if (selection.collections) {
      if (
        !this.deps.workspace ||
        collections.some(
          (c) => selection.collections?.[c] && !this.deps.workspace?.supported.includes(c),
        )
      )
        throw new PreviewError('operation_restricted')
      selection = {
        ...selection,
        review: selection.review ?? new WorkspaceReview(selection.collections, this.deps.workspace),
      }
      this.workspaceReview = undefined
    }
    if (backup) {
      await this.refreshThemeAvailability(selection, accountId, opGen)
      return this.rollbackLocalSettings(accountId, opGen, meta, backup, selection)
    }

    const isDecisionStep = !!(
      selection.review &&
      selection.response &&
      selection.response.choice !== 'apply'
    )
    const trackAuto = !backup && !isDecisionStep
    let autoOutcome: AutoSyncOutcome = 'skipped'
    if (trackAuto) this.auto?.began()
    const finishSync = (snapshot: WireSyncSnapshot): WireSyncSnapshot => {
      if (trackAuto) autoOutcome = autoSyncOutcomeOf(snapshot)
      return snapshot
    }

    try {
      const deviceId = await this.resolveDeviceId(accountId, opGen)
      if (!deviceId) {
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: true,
            ...initialMeta,
            problem: 'storage',
          }),
        )
      }

      const dataDir = this.accountDataDir(accountId)
      try {
        await ensurePrivateDir(this.deps.profile, this.syncDir())
        await ensurePrivateDir(this.deps.profile, this.accountsRootDir())
        await ensurePrivateDir(this.deps.profile, dataDir)
        await ensurePrivateDir(this.deps.profile, join(dataDir, 'backups'))
      } catch (error) {
        const problem: WireSyncProblem =
          error instanceof InternalSyncError
            ? error.problem
            : isPermissionErrno(error)
              ? 'permissions'
              : 'storage'
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: true,
            ...initialMeta,
            problem,
          }),
        )
      }

      const telemetry: RunTelemetry = {
        cancelled: false,
        applyError: null,
        storageError: null,
        backendFailure: null,
        unresolvedPutFailures: new Map(),
      }
      let result: Awaited<ReturnType<ConfigSyncManager['sync']>>
      let clientReview: PendingClientReview | undefined
      try {
        const rawBackend = this.deps.backend(deviceId, accountId, op.abort.signal)
        const guardedBackend = this.createGuardedBackend(
          rawBackend,
          accountId,
          opGen,
          op.abort.signal,
          telemetry,
        )
        if (op.fresh) {
          const current = await guardedBackend.status()
          if (!sameEmptyVault(op.fresh, guardedBackend, deviceId, current))
            throw new InternalSyncError('generation')
        }
        const manager = this.createManager(
          accountId,
          deviceId,
          opGen,
          op.abort.signal,
          guardedBackend,
          telemetry,
          selection,
        )
        op.manager = manager
        if (selection.review && selection.response && selection.response.choice !== 'apply') {
          const owner: LocalBotOwnerIdentity | undefined =
            selection.response.choice === 'takeover'
              ? {
                  hostId: await this.resolveHostId(opGen),
                  hostName: this.resolveHostName(),
                  deviceId,
                }
              : undefined
          await selection.review.decide(
            manager,
            selection.response,
            deviceId,
            () => this.assertAlive(opGen, accountId),
            owner,
          )
          this.assertAlive(opGen, accountId)
          if (telemetry.deferred) selection.review.summary.deferred = telemetry.deferred
          this.workspaceReview = { accountId, selection, review: selection.review }
          if (
            selection.response.choice === 'takeover' &&
            !selection.review.pending &&
            this.binding
          ) {
            const preferences = this.binding.preferences
            await manager.dispose()
            op.manager = undefined
            return this.syncBotPersonas(accountId, opGen, op, preferences)
          }
          this.auto?.localChanged()
          await this.collectStatistics(manager, accountId, opGen)
          const current = await this.readMetaSnapshotFields(accountId)
          return this.issueSnapshot(opGen, accountId, true, {
            ...initialMeta,
            ...current,
            state: 'ready',
            hasKey: true,
            ...(selection.review.pending
              ? { state: 'error' as const, problem: 'review' as const }
              : {}),
          })
        }
        if (selection.collections?.botPersonas && !selection.collections.botPersonasBackupOnly) {
          await manager.retryBackupOnlyBots()
          this.assertAlive(opGen, accountId)
        }
        const acceptGenerationReset = this.acceptNextGenerationReset
        result = await manager.sync({ acceptGenerationReset })
        if (result.status === 'ok') {
          this.acceptNextGenerationReset = false
        }
        if (
          selection.client &&
          result.status === 'ok' &&
          telemetry.unresolvedPutFailures.size === 0
        ) {
          const resolution = await this.resolveClientPreferences(
            manager,
            accountId,
            opGen,
            selection,
          )
          if (resolution === 'resolved') {
            this.assertAlive(opGen, accountId)
            const next = await manager.sync({ acceptGenerationReset: false })
            result = {
              ...next,
              pulled: result.pulled + next.pulled,
              pushed: result.pushed + next.pushed,
            }
          } else clientReview = resolution
        }
        if (result.status === 'ok') await this.collectStatistics(manager, accountId, opGen)
        if (selection.review) {
          if (result.status === 'ok') await selection.review.refresh(manager)
          this.assertAlive(opGen, accountId)
          if (telemetry.deferred) selection.review.summary.deferred = telemetry.deferred
          this.workspaceReview = { accountId, selection, review: selection.review }
        }
      } catch (error) {
        if (error instanceof CipherUnavailableError) {
          if (trackAuto) autoOutcome = 'blocked'
          throw error
        }
        if (
          telemetry.cancelled ||
          error instanceof SyncCancelledError ||
          op.abort.signal.aborted ||
          !this.isAlive(opGen, accountId)
        ) {
          throw new SyncCancelledError()
        }
        const updatedMeta = await this.readMetaSnapshotFields(accountId)
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: true,
            ...initialMeta,
            ...updatedMeta,
            problem: telemetry.backendFailure ?? classifyBackendError(error, op.abort.signal),
          }),
        )
      }
      if (telemetry.cancelled || op.abort.signal.aborted || !this.isAlive(opGen, accountId)) {
        throw new SyncCancelledError()
      }

      const updatedMeta = await this.readMetaSnapshotFields(accountId)
      const finalMeta = { ...initialMeta, ...updatedMeta }

      if (result.status === 'disabled') {
        throw new SyncCancelledError()
      }
      if (result.status === 'locked') {
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'no-key',
            hasKey: false,
            ...finalMeta,
            problem: 'key',
          }),
        )
      }
      if (result.status === 'pro_required') {
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: true,
            ...finalMeta,
            pulled: result.pulled,
            pushed: result.pushed,
            problem: 'permissions',
          }),
        )
      }
      if (result.status === 'generation_mismatch') {
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: true,
            ...finalMeta,
            pulled: result.pulled,
            pushed: result.pushed,
            problem: 'generation',
          }),
        )
      }
      // The manager can now return an error when a conditional upload exhausts its retries.
      // Keep the backend's typed reason even when the manager reports a generic failure.
      if (result.status === 'error' || telemetry.unresolvedPutFailures.size > 0) {
        if (telemetry.storageError instanceof CipherUnavailableError) {
          if (trackAuto) autoOutcome = 'blocked'
          throw telemetry.storageError
        }
        let problem: WireSyncProblem
        if (telemetry.applyError) {
          problem =
            telemetry.applyError instanceof PreviewError
              ? classifyBackendError(telemetry.applyError)
              : isPermissionErrno(telemetry.applyError)
                ? 'permissions'
                : 'storage'
        } else if (telemetry.backendFailure) {
          problem = telemetry.backendFailure
        } else if (telemetry.storageError) {
          problem =
            telemetry.storageError instanceof InternalSyncError
              ? telemetry.storageError.problem
              : isPermissionErrno(telemetry.storageError)
                ? 'permissions'
                : 'storage'
        } else {
          problem = classifyManagerErrorString(result.error)
          if (problem === 'sync' && telemetry.unresolvedPutFailures.size > 0) {
            const reasons = [...telemetry.unresolvedPutFailures.values()]
            problem = reasons.includes('generation')
              ? 'generation'
              : reasons.includes('permissions')
                ? 'permissions'
                : reasons.includes('conflict')
                  ? 'conflict'
                  : reasons[0]!
          }
        }
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            state: 'error',
            hasKey: true,
            ...finalMeta,
            ...(result.status === 'error' ? {} : { pulled: result.pulled, pushed: result.pushed }),
            problem,
          }),
        )
      }

      if (clientReview || result.conflicts.length > 0) {
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            ...(clientReview ? { review: clientReview } : {}),
            state: 'error',
            hasKey: true,
            ...finalMeta,
            pulled: result.pulled,
            pushed: result.pushed,
            problem: 'conflict',
          }),
        )
      }

      if (selection.review?.pending) {
        return finishSync(
          this.issueSnapshot(opGen, accountId, true, {
            ...finalMeta,
            state: 'error',
            hasKey: true,
            problem: 'review',
            pulled: result.pulled,
            pushed: result.pushed,
          }),
        )
      }
      if (this.binding?.accountId === accountId) this.binding.replayDesktop = !selection.desktop
      return finishSync(
        this.issueSnapshot(opGen, accountId, true, {
          state: 'ready',
          hasKey: true,
          ...finalMeta,
          pulled: result.pulled,
          pushed: result.pushed,
        }),
      )
    } finally {
      if (trackAuto) this.auto?.ended(autoOutcome)
    }
  }

  private async collectStatistics(
    manager: ConfigSyncManager,
    accountId: string,
    opGen: number,
  ): Promise<void> {
    const binding = this.binding
    if (binding?.accountId !== accountId || !binding.preferences.enabled) return
    const { objectCount, syncedDomainCount } = await manager.getObjectStats()
    this.assertAlive(opGen, accountId)
    if (this.binding === binding)
      binding.statistics = { objects: objectCount, domains: syncedDomainCount }
  }

  private createManager(
    accountId: string,
    deviceId: string,
    opGen: number,
    signal: AbortSignal,
    guardedBackend: SyncStorageBackend,
    telemetry: RunTelemetry,
    selection: SyncSelection = DEFAULT_SELECTION,
  ): ConfigSyncManager {
    const optionalDomains = optionalChoices(selection.collections ?? {})
    const binding = this.binding
    const push =
      this.deps.relay &&
      binding?.accountId === accountId &&
      binding.preferences.enabled &&
      binding.preferences.relayPush
        ? this.deps.relay
        : undefined
    if (push) this.relayFailed = false
    const notifier = push?.sender(
      {
        accountId,
        deviceId,
        groups: new Set(
          selection.desktop ? [...selection.fields.values()].map(({ section }) => section) : [],
        ),
        client: selection.client,
        collections: selection.collections,
        active: () => !signal.aborted && this.binding === binding && this.isAlive(opGen, accountId),
      },
      () => {
        this.relayFailed = true
      },
    )
    const adapter = this.createSafeAdapter(accountId, opGen, signal, telemetry, selection, deviceId)
    selection.review?.bind(adapter, deviceId)
    // Upstream sync runs collections directly (only S6 executable gate and
    // conflicts wait for user review). Only supply a no-op reviewCollections
    // hook during explicit syncReview decisions so `reviewedRemoteUnchanged`
    // can validate the reviewed remote revision before applying.
    const enableRemoteRevisionCheck = !!(
      selection.review &&
      selection.response &&
      selection.response.choice !== 'apply'
    )
    const manager = new ConfigSyncManager({
      accountId,
      deviceId,
      dataDir: this.accountDataDir(accountId),
      keyStore: this.createGuardedKeyStore(accountId, opGen, telemetry),
      backend: guardedBackend,
      adapter,
      ...(enableRemoteRevisionCheck ? { reviewCollections: () => {} } : {}),
      enabledDomains: selection.desktop && !binding?.replayDesktop ? ['settings'] : [],
      optionalDomains,
      ...(notifier ? { peerNotifier: notifier } : {}),
      ...(selection.client
        ? {
            reviewedClientPrefs: (local, baseline) =>
              reviewedClientPrefs(local, baseline, selection.themeAvailability),
          }
        : {}),
      canReplaceSetting: (key, baseline) =>
        supportsThemePreference(selection.themeAvailability, key, baseline),
      // Legacy desktop grants did not carry a choice. Preserve their explicit review requirement.
      requireExecutableGate: binding?.preferences.executableGate ?? true,
      isSyncEnabled: () => !signal.aborted && this.isAlive(opGen, accountId),
      now: this.now,
    })
    if (selection.client || selection.collections || binding?.replayDesktop) {
      // A single vault cursor may have advanced while a domain was off.
      // Explicitly restore those domains for the first run after re-enabling.
      const domains: ConfigSyncDomain[] = []
      if (selection.desktop) domains.push('settings')
      if (selection.client) domains.push('client-prefs')
      if (selection.collections) domains.push(...collectionDomains(selection.collections))
      manager.updateDomainConfig(domains, optionalDomains)
    }
    return manager
  }

  private async resolveDeviceId(accountId: string, opGen: number): Promise<string | null> {
    try {
      const raw = await this.deps.deviceId()
      this.assertAlive(opGen, accountId)
      if (typeof raw !== 'string') return null
      const trimmed = raw.trim()
      if (trimmed.length === 0 || /[\r\n\0]/.test(trimmed)) return null
      return trimmed
    } catch (error) {
      if (error instanceof SyncCancelledError || !this.isAlive(opGen, accountId)) {
        throw new SyncCancelledError()
      }
      return null
    }
  }

  private async resolveDeviceIdForTakeover(opGen: number): Promise<string | null> {
    try {
      const raw = await this.deps.deviceId()
      this.assertAlive(opGen)
      if (typeof raw !== 'string') return null
      const trimmed = raw.trim()
      if (trimmed.length === 0 || /[\r\n\0]/.test(trimmed)) return null
      return trimmed
    } catch (error) {
      if (error instanceof SyncCancelledError || !this.isAlive(opGen)) {
        throw new SyncCancelledError()
      }
      return null
    }
  }

  private async resolveHostId(opGen: number): Promise<string | null> {
    if (!this.deps.hostId) return null
    try {
      const raw = await this.deps.hostId()
      this.assertAlive(opGen)
      if (typeof raw !== 'string') return null
      const trimmed = raw.trim()
      return trimmed.length > 0 && !/[\r\n\0]/.test(trimmed) ? trimmed : null
    } catch (error) {
      if (error instanceof SyncCancelledError || !this.isAlive(opGen)) {
        throw new SyncCancelledError()
      }
      return null
    }
  }

  private resolveHostName(): string | null {
    const custom =
      this.deps.hostName?.() ?? this.deps.settings.snapshot().appearance?.thisComputerName ?? ''
    const trimmed = typeof custom === 'string' ? custom.trim() : ''
    if (trimmed.length > 0 && !/[\r\n\0]/.test(trimmed)) return trimmed
    const osName = hostname().trim()
    return osName.length > 0 && !/[\r\n\0]/.test(osName) ? osName : null
  }

  private async hasSyncedBotBackup(accountId: string, botId: string): Promise<boolean> {
    const file = join(this.accountDataDir(accountId), 'state.json')
    const state = await readJsonFile(file)
    if (
      state.kind !== 'ok' ||
      !isPlainObject(state.value) ||
      state.value.version !== STATE_FILE_VERSION ||
      !isPlainObject(state.value.items)
    ) {
      return false
    }
    const entry = state.value.items[`optional\0bot-persona:${botId}`]
    if (!isPlainObject(entry) || !isPlainObject(entry.record)) return false
    if (entry.record.deleted === true) return false
    const value = entry.record.value
    return isPlainObject(value) && value.kind === 'bot_persona' && value.id === botId
  }

  /**
   * Explicitly takes over an offline remote Bot onto this computer using the synced backup
   * (restoring persona + deferred Bot memory and publishing the new Home Host claim) or the
   * caller-supplied offline fallback when no synced backup or sync vault is available.
   */
  async takeoverBot(request: TakeoverBotRequest): Promise<WireTakeoverBotResult> {
    if (this.closed) throw new PreviewError('operation_restricted')
    let botId: string
    let fallback: ConfigSyncBotTakeoverFallback | undefined
    try {
      botId = parseTakeoverBotId(request.botId)
      fallback = parseBotTakeoverFallback(request.fallback)
    } catch {
      throw new PreviewError('invalid_request')
    }
    if (!this.deps.workspace?.supported.includes('botPersonas')) {
      throw new PreviewError('operation_restricted')
    }
    if (this.activeOperation) {
      throw new PreviewError('session_busy')
    }

    const opGen = this.generation
    const abort = new AbortController()
    const op: ActiveOperation = { generation: opGen, accountId: null, abort }
    this.activeOperation = op
    const done = Promise.withResolvers<void>()
    this.registerDraining(null, done.promise)

    try {
      try {
        await this.deps.ready()
      } catch (error) {
        if (!this.isAlive(opGen)) throw new PreviewError('operation_restricted')
        if (error instanceof PreviewError) throw error
        throw new PreviewError('request_failed')
      }
      this.assertAlive(opGen)

      const deviceId = await this.resolveDeviceIdForTakeover(opGen)
      if (!deviceId) throw new PreviewError('request_failed')

      const owner: LocalBotOwnerIdentity = {
        hostId: await this.resolveHostId(opGen),
        hostName: this.resolveHostName(),
        deviceId,
      }

      const cloud = this.deps.cloud()
      const accountId = cloud ? normalizeAccountId(this.deps.accountId()) : null
      if (accountId) {
        this.registerDraining(accountId, done.promise)
        op.accountId = accountId
        await this.waitForDrainingAccount(accountId, opGen, done.promise)
      }

      let canUseManager = false
      if (cloud && accountId && (await isCipherReady(this.cipher))) {
        try {
          await this.checkPathsReadOnly(accountId)
          const inspectedKey = await this.inspectKeyReadOnly(accountId)
          if (inspectedKey.kind === 'present') {
            inspectedKey.masterKey.fill(0)
            const meta = await this.inspectLocalMetaReadOnly(accountId)
            canUseManager = meta.kind === 'ok'
          }
        } catch (error) {
          if (error instanceof SyncCancelledError || !this.isAlive(opGen)) {
            throw new SyncCancelledError()
          }
          canUseManager = false
        }
      }

      if (canUseManager && accountId) {
        this.assertAlive(opGen, accountId)
        const hasBackup = await this.hasSyncedBotBackup(accountId, botId)
        this.assertAlive(opGen, accountId)
        if (!hasBackup && !fallback) {
          throw new PreviewError('not_found')
        }

        const dataDir = this.accountDataDir(accountId)
        await ensurePrivateDir(this.deps.profile, this.syncDir())
        await ensurePrivateDir(this.deps.profile, this.accountsRootDir())
        await ensurePrivateDir(this.deps.profile, dataDir)
        await ensurePrivateDir(this.deps.profile, join(dataDir, 'backups'))
        this.assertAlive(opGen, accountId)

        let preferences: SyncPreferences | null | undefined =
          this.binding?.accountId === accountId ? this.binding.preferences : null
        if (!preferences) {
          preferences = await readSyncPreferences(
            this.preferencesFile(accountId),
            this.cipher,
            accountId,
          ).catch(() => null)
          this.assertAlive(opGen, accountId)
        }

        const supportsMemory = this.deps.workspace.supported.includes('memory')
        const takeoverChoices: CollectionChoices = {
          botPersonas: true,
          ...(supportsMemory ? { memory: true } : {}),
        }
        const takeoverTelemetry: RunTelemetry = {
          cancelled: false,
          applyError: null,
          storageError: null,
          backendFailure: null,
          unresolvedPutFailures: new Map(),
        }
        const takeoverAdapter = this.deps.workspace.create(
          takeoverChoices,
          deviceId,
          () => {
            if (op.abort.signal.aborted) throw new SyncCancelledError()
            this.assertAlive(opGen, accountId)
          },
          owner,
        )
        const takeoverManager = new ConfigSyncManager({
          accountId,
          deviceId,
          dataDir,
          keyStore: this.createGuardedKeyStore(accountId, opGen, takeoverTelemetry),
          backend: createOfflineTakeoverBackend(),
          adapter: takeoverAdapter,
          enabledDomains: supportsMemory ? ['optional', 'memory'] : ['optional'],
          optionalDomains: {
            botPersonas: true,
            routines: false,
            sshBookmarks: false,
            modelProviders: false,
          },
          requireExecutableGate: preferences?.executableGate ?? true,
          isSyncEnabled: () => !op.abort.signal.aborted && this.isAlive(opGen, accountId),
          now: this.now,
        })
        op.manager = takeoverManager
        try {
          await takeoverManager.takeoverBotPersona(botId, owner, fallback)
        } catch (error) {
          if (error instanceof PreviewError) throw error
          if (
            error instanceof SyncCancelledError ||
            op.abort.signal.aborted ||
            !this.isAlive(opGen, accountId)
          ) {
            throw new SyncCancelledError()
          }
          if (error instanceof Error && error.message.startsWith('No synced backup found for Bot '))
            throw new PreviewError('not_found')
          throw new PreviewError('request_failed')
        } finally {
          await takeoverManager.dispose().catch(() => {})
          if (op.manager === takeoverManager) op.manager = undefined
        }
        this.assertAlive(opGen, accountId)

        let synced = false
        if (preferences?.enabled && preferences.collections?.botPersonas) {
          const postTelemetry: RunTelemetry = {
            cancelled: false,
            applyError: null,
            storageError: null,
            backendFailure: null,
            unresolvedPutFailures: new Map(),
          }
          try {
            const rawBackend = this.deps.backend(deviceId, accountId, op.abort.signal)
            const guardedBackend = this.createGuardedBackend(
              rawBackend,
              accountId,
              opGen,
              op.abort.signal,
              postTelemetry,
            )
            const postChoices: CollectionChoices = {
              botPersonas: true,
              ...(preferences.collections.botPersonasBackupOnly
                ? { botPersonasBackupOnly: true }
                : {}),
            }
            const postAdapter = this.deps.workspace.create(
              postChoices,
              deviceId,
              () => {
                if (op.abort.signal.aborted) throw new SyncCancelledError()
                this.assertAlive(opGen, accountId)
              },
              owner,
            )
            const push = this.deps.relay && preferences.relayPush ? this.deps.relay : undefined
            if (push) this.relayFailed = false
            const notifier = push?.sender(
              {
                accountId,
                deviceId,
                groups: new Set(),
                client: false,
                collections: postChoices,
                active: () => !op.abort.signal.aborted && this.isAlive(opGen, accountId),
              },
              () => {
                this.relayFailed = true
              },
            )
            const postManager = new ConfigSyncManager({
              accountId,
              deviceId,
              dataDir,
              keyStore: this.createGuardedKeyStore(accountId, opGen, postTelemetry),
              backend: guardedBackend,
              adapter: postAdapter,
              enabledDomains: ['optional'],
              optionalDomains: {
                botPersonas: true,
                routines: false,
                sshBookmarks: false,
                modelProviders: false,
              },
              ...(notifier ? { peerNotifier: notifier } : {}),
              requireExecutableGate: preferences.executableGate ?? true,
              isSyncEnabled: () => !op.abort.signal.aborted && this.isAlive(opGen, accountId),
              now: this.now,
            })
            op.manager = postManager
            try {
              const syncResult = await postManager.sync({ acceptGenerationReset: false })
              this.assertAlive(opGen, accountId)
              if (syncResult.status === 'ok' && postTelemetry.unresolvedPutFailures.size === 0) {
                synced = true
                await this.collectStatistics(postManager, accountId, opGen)
              }
            } finally {
              await postManager.dispose().catch(() => {})
              if (op.manager === postManager) op.manager = undefined
            }
          } catch (error) {
            if (
              error instanceof SyncCancelledError ||
              op.abort.signal.aborted ||
              !this.isAlive(opGen, accountId)
            ) {
              throw new SyncCancelledError()
            }
            // Best-effort post-takeover sync: local Bot instantiation already succeeded and
            // pendingUpload stays recorded in state.json for the next sync.
          }
        }

        if (!synced) {
          this.auto?.localChanged()
        }
        if (this.workspaceReview?.accountId === accountId && !this.workspaceReview.review.pending) {
          this.workspaceReview = undefined
        }
        const updatedMeta = await this.readMetaSnapshotFields(accountId)
        this.assertAlive(opGen, accountId)
        const syncSnapshot = this.issueSnapshot(opGen, accountId, true, {
          state: 'ready',
          hasKey: true,
          ...updatedMeta,
        })
        this.publishSnapshot(syncSnapshot)
        return {
          action: 'takeoverBot',
          botId,
          source: hasBackup ? 'backup' : 'fallback',
          synced,
          sync: syncSnapshot,
        }
      }

      if (!fallback) {
        throw new PreviewError('not_found')
      }

      const fallbackAdapter = this.deps.workspace.create(
        { botPersonas: true },
        deviceId,
        () => {
          if (op.abort.signal.aborted) throw new SyncCancelledError()
          this.assertAlive(opGen)
        },
        owner,
      )
      const itemId = `bot-persona:${botId}`
      const applyResult = await fallbackAdapter.applyRemoteChanges({
        settings: {},
        upserts: [
          {
            domain: 'optional',
            itemId,
            value: {
              kind: 'bot_persona',
              id: botId,
              name: fallback.name,
              handle: fallback.handle,
              description: fallback.description,
              avatar: structuredClone(fallback.avatar),
              agentId: fallback.agentId,
              model: fallback.model,
              effort: fallback.effort,
              roleMarkdown: fallback.roleMarkdown,
              limits: structuredClone(fallback.limits ?? DEFAULT_BOT_LIMITS),
              syncMode: 'single_host',
              homeHostId: owner.hostId,
              homeHostName: owner.hostName,
              homeDeviceId: owner.deviceId,
              homeClaimedAt: this.now(),
              forceInstantiate: true,
            },
          },
        ],
        deletes: [],
      })
      this.assertAlive(opGen)
      const outcome = applyResult?.upserts?.find(
        (entry) => entry.domain === 'optional' && entry.itemId === itemId,
      )
      if (!outcome || outcome.status !== 'applied') {
        throw new PreviewError('request_failed')
      }
      return {
        action: 'takeoverBot',
        botId,
        source: 'fallback',
        synced: false,
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      if (error instanceof SyncCancelledError || !this.isAlive(opGen)) {
        throw new PreviewError('operation_restricted')
      }
      throw new PreviewError('request_failed')
    } finally {
      if (op.manager) {
        await op.manager.dispose().catch(() => {})
        op.manager = undefined
      }
      if (this.activeOperation === op) {
        this.activeOperation = null
      }
      done.resolve()
      if (!this.activeOperation && this.pendingPeer) {
        const run = this.pendingPeer
        this.pendingPeer = undefined
        run()
      }
    }
  }

  async compare(data: unknown): Promise<CompareResponse> {
    const request = comparisonRequest(data)
    if (!request) throw new PreviewError('invalid_request')
    const gen = this.generation
    const pending = this.workspaceReview
    const binding = this.binding
    const accountId = this.lastRevisionAccountId
    if (
      !pending ||
      !accountId ||
      !binding ||
      !binding.preferences.enabled ||
      accountId !== pending.accountId ||
      binding.accountId !== accountId
    )
      throw new PreviewError('conflict')
    const check = () => {
      if (
        !this.isAlive(gen, accountId) ||
        this.activeOperation ||
        this.revision !== request.revision ||
        this.compareTicket !== request.ticket ||
        this.workspaceReview !== pending ||
        this.binding !== binding
      )
        throw new PreviewError('conflict')
    }
    const grants = async () => {
      check()
      await this.checkPathsReadOnly(accountId)
      check()
      const prefs = await readSyncPreferences(
        this.preferencesFile(accountId),
        this.cipher,
        accountId,
      )
      check()
      if (!prefs?.enabled || !isDeepStrictEqual(prefs, binding.preferences))
        throw new PreviewError('conflict')
      return prefs.collections ?? {}
    }
    try {
      const choices = await grants()
      const key = await this.inspectKeyReadOnly(accountId)
      if (key.kind !== 'present') throw new PreviewError('conflict')
      key.masterKey.fill(0)
      check()
      const file = join(this.accountDataDir(accountId), 'state.json')
      const state = await readJsonFile(file)
      check()
      if (
        state.kind !== 'ok' ||
        !isPlainObject(state.value) ||
        state.value.version !== STATE_FILE_VERSION
      )
        throw new PreviewError('conflict')
      const result = await pending.review.compare(request, state.value.conflicts, choices, check)
      await grants()
      const current = await readJsonFile(file)
      check()
      if (
        current.kind !== 'ok' ||
        !isPlainObject(current.value) ||
        current.value.version !== STATE_FILE_VERSION ||
        !isDeepStrictEqual(current.value.conflicts, state.value.conflicts)
      )
        throw new PreviewError('conflict')
      return result
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  async handle(data: unknown): Promise<WireSyncSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const req = parseRequest(data)
    if (req.action !== 'syncResetVault') this.clearVaultReset()
    if (req.action === 'syncStatus') {
      const snapshot = await this.handleStatus()
      this.hasPublishedSnapshot = true
      return snapshot
    }
    try {
      const snapshot = await this.runMutation(req)
      this.hasPublishedSnapshot = true
      return snapshot
    } finally {
      if (req.action === 'syncResetVault') this.clearVaultReset()
    }
  }
}
