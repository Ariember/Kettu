// Manual E2EE preference sync for GPUI desktop. Reuses src/host-services/sync
// (ConfigSyncManager, SafeStorageSyncKeyStore, provider, crypto) under strict
// locked-profile containment, non-plaintext key storage, and a narrow safe
// bidirectional whitelist of ordinary general/appearance/thread/notifications preferences.
import { createHash } from 'node:crypto'
import { lstat, readdir } from 'node:fs/promises'
import { isAbsolute, join } from 'node:path'
import { isHarnessId } from '@shared/agents'
import {
  isConfigSyncDomain,
  type ConfigSyncDomain,
  type SyncRemoteItemMeta,
  type SyncStorageBackend,
} from '@shared/config-sync'
import type { SettingsFile } from '@shared/settings'
import { isInside } from '../../../src/agent-host/paths'
import { privateFolder } from '../../../src/daemon/key'
import { readJsonFile } from '../../../src/host-services/json-file'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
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
} from '../../../src/host-services/sync/manager'
import {
  PORTABLE_SETTINGS_KEYS,
  type ExportedSyncItems,
  type LocalSyncInput,
} from '../../../src/host-services/sync/provider'
import { liveIdentityCipher } from './live-identity-cipher'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

export type WireSyncAction = 'syncStatus' | 'syncCreate' | 'syncCopy' | 'syncRestore' | 'syncNow'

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

export interface WireSyncSnapshot {
  action: 'sync'
  revision: number
  state: WireSyncState
  hasKey: boolean
  lastSyncAt?: number
  pulled?: number
  pushed?: number
  backupCount?: number
  problem?: WireSyncProblem
  copied?: boolean
}

export interface LiveConfigSyncDeps {
  profile: string
  cloud(): boolean
  accountId(): string | null
  deviceId(): Promise<string>
  settings: Pick<LiveSettings, 'snapshot' | 'applyExternalPatch'>
  ready(): Promise<void>
  backend(deviceId: string, accountId: string, signal: AbortSignal): SyncStorageBackend
  copyRecoveryCode(code: string, signal: AbortSignal): Promise<void>
  cipher?: IdentityCipher
  now?: () => number
}

type SyncSection = 'general' | 'appearance' | 'thread' | 'notifications'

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
  'general.sessionTitles',
  'general.promptSuggestions',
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
  'notifications.botWork',
  'notifications.updates',
  'notifications.planLimits',
  'notifications.sound',
  'notifications.soundTiming',
  'notifications.sounds',
  'notifications.badge',
] as const

export type SafeSyncSettingKey = (typeof SAFE_SYNC_SETTINGS_KEYS)[number]

const PORTABLE_SETTINGS_KEY_SET: ReadonlySet<string> = new Set(PORTABLE_SETTINGS_KEYS)
const SAFE_SYNC_SETTINGS_BY_SECTION: Readonly<Record<SyncSection, readonly string[]>> = {
  general: [],
  appearance: [],
  thread: [],
  notifications: [],
}
const SAFE_SYNC_KEY_PAIRS = new Map<string, { section: SyncSection; field: string }>()

for (const dotted of SAFE_SYNC_SETTINGS_KEYS) {
  if (!PORTABLE_SETTINGS_KEY_SET.has(dotted)) {
    throw new Error(`Safe sync setting key is not in PORTABLE_SETTINGS_KEYS: ${dotted}`)
  }
  const dot = dotted.indexOf('.')
  const section = dotted.slice(0, dot) as SyncSection
  const field = dotted.slice(dot + 1)
  ;(SAFE_SYNC_SETTINGS_BY_SECTION[section] as string[]).push(field)
  SAFE_SYNC_KEY_PAIRS.set(dotted, { section, field })
}

const STATUS_KEYS: ReadonlySet<string> = new Set(['action'])
const MUTATION_KEYS: ReadonlySet<string> = new Set(['action', 'confirmed', 'revision'])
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

type ParsedRequest =
  | { action: 'syncStatus' }
  | { action: 'syncCreate'; revision: number }
  | { action: 'syncCopy'; revision: number }
  | { action: 'syncRestore'; revision: number; recoveryCode: string }
  | { action: 'syncNow'; revision: number }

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

interface LocalMetaInspection {
  kind: 'ok'
  lastSyncAt?: number
  backupCount: number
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
}

interface ActiveOperation {
  generation: number
  accountId: string | null
  abort: AbortController
  manager?: ConfigSyncManager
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
    case 'syncCreate':
    case 'syncCopy':
    case 'syncNow': {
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

function pickSafeSyncSettings(snapshot: SettingsFile): Partial<SettingsFile> {
  const out: Record<string, Record<string, unknown>> = {}
  for (const [section, keys] of Object.entries(SAFE_SYNC_SETTINGS_BY_SECTION) as Array<
    [SyncSection, readonly string[]]
  >) {
    const group = snapshot[section] as unknown as Record<string, unknown> | undefined
    if (!group || typeof group !== 'object') continue
    const sectionOut: Record<string, unknown> = {}
    for (const field of keys) {
      if (!Object.hasOwn(group, field)) continue
      const raw = group[field]
      if (raw === undefined) continue
      if (section === 'general' && field === 'defaultAgent') {
        if (raw === null) {
          sectionOut[field] = null
        } else if (typeof raw === 'string' && isHarnessId(raw)) {
          sectionOut[field] = raw
        }
        continue
      }
      sectionOut[field] = structuredClone(raw)
    }
    if (Object.keys(sectionOut).length > 0) {
      out[section] = sectionOut
    }
  }
  return out as Partial<SettingsFile>
}

function buildSafeExternalPatch(
  remoteSettings: Record<string, unknown>,
): Record<string, Record<string, unknown>> {
  const patch: Record<string, Record<string, unknown>> = {}
  for (const [dottedKey, value] of Object.entries(remoteSettings)) {
    const mapped = SAFE_SYNC_KEY_PAIRS.get(dottedKey)
    if (!mapped || value === undefined) continue
    if (mapped.section === 'general' && mapped.field === 'defaultAgent') {
      if (value !== null && (typeof value !== 'string' || !isHarnessId(value))) {
        continue
      }
    }
    try {
      const validated = validateSettingsPatch({
        [mapped.section]: { [mapped.field]: structuredClone(value) },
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

export class LiveConfigSync {
  private readonly cipher: IdentityCipher
  private readonly now: () => number
  private closed = false
  private generation = 0
  private revision = 0
  private lastRevisionAccountId: string | null = null
  private lastRevisionCloud = false
  private activeOperation: ActiveOperation | null = null
  private readonly drainingOps = new Set<Promise<void>>()
  private readonly drainingByAccount = new Map<string, Set<Promise<void>>>()

  constructor(private readonly deps: LiveConfigSyncDeps) {
    this.cipher = deps.cipher ?? liveIdentityCipher
    this.now = deps.now ?? (() => Date.now())
  }

  invalidate(): void {
    this.generation += 1
    this.revision += 1
    this.lastRevisionAccountId = null
    this.lastRevisionCloud = false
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
    fields: Omit<WireSyncSnapshot, 'action' | 'revision'>,
  ): WireSyncSnapshot {
    if (this.closed || opGen !== this.generation) {
      throw new PreviewError('operation_restricted')
    }
    const revision = ++this.revision
    this.lastRevisionAccountId = accountId
    this.lastRevisionCloud = cloud
    const out: WireSyncSnapshot = {
      action: 'sync',
      revision,
      state: fields.state,
      hasKey: fields.hasKey,
    }
    if (fields.lastSyncAt !== undefined) out.lastSyncAt = fields.lastSyncAt
    if (fields.pulled !== undefined) out.pulled = fields.pulled
    if (fields.pushed !== undefined) out.pushed = fields.pushed
    if (fields.backupCount !== undefined) out.backupCount = fields.backupCount
    if (fields.problem !== undefined) out.problem = fields.problem
    if (fields.copied !== undefined) out.copied = fields.copied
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
    const stateRead = await readJsonFile(stateFile)
    if (stateRead.kind === 'unreadable') {
      return { kind: 'corrupt', problem: 'storage' }
    }
    if (stateRead.kind === 'ok') {
      if (!isPlainObject(stateRead.value) || stateRead.value.version !== STATE_FILE_VERSION) {
        return { kind: 'corrupt', problem: 'storage' }
      }
      const rawLast = stateRead.value.lastSyncAt
      if (rawLast !== null && rawLast !== undefined) {
        if (typeof rawLast !== 'number' || !Number.isSafeInteger(rawLast) || rawLast < 0) {
          return { kind: 'corrupt', problem: 'storage' }
        }
        lastSyncAt = rawLast
      }
    }

    let backupCount = 0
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
      backupCount = indexRead.value.snapshots.length
    }

    return {
      kind: 'ok',
      ...(lastSyncAt !== undefined ? { lastSyncAt } : {}),
      backupCount,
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
      list: (params) => guardCall(() => rawBackend.list(params)),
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

  private createSafeAdapter(
    accountId: string,
    opGen: number,
    signal: AbortSignal,
    telemetry: RunTelemetry,
  ): LocalSyncAdapter {
    return {
      readLocalInput: async (): Promise<LocalSyncInput> => {
        if (signal.aborted || !this.isAlive(opGen, accountId)) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        return {
          settings: pickSafeSyncSettings(this.deps.settings.snapshot()),
        }
      },
      applyRemoteChanges: async (batch: SyncApplyBatch): Promise<void> => {
        if (signal.aborted || !this.isAlive(opGen, accountId)) {
          telemetry.cancelled = true
          throw new SyncCancelledError()
        }
        const patch = buildSafeExternalPatch(batch.settings)
        if (Object.keys(patch).length === 0) return
        try {
          await this.deps.settings.applyExternalPatch(patch)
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
        const patch = buildSafeExternalPatch(snapshotState.settings)
        if (Object.keys(patch).length === 0) return
        try {
          await this.deps.settings.applyExternalPatch(patch)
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
              backupCount: meta.backupCount,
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

    return this.issueSnapshot(opGen, accountId, true, {
      state: hasKey ? 'ready' : 'no-key',
      hasKey,
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
      backupCount: meta.backupCount,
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
    if (
      this.revision === 0 ||
      req.revision !== this.revision ||
      this.lastRevisionCloud !== currentCloud ||
      this.lastRevisionAccountId !== currentAccount
    ) {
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

      switch (req.action) {
        case 'syncCreate':
          return await this.executeCreate(accountId, opGen, op)
        case 'syncCopy':
          return await this.executeCopy(accountId, opGen, op)
        case 'syncRestore':
          return await this.executeRestore(accountId, req.recoveryCode, opGen, op)
        case 'syncNow':
          return await this.executeSyncNow(accountId, opGen, op)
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
    }
  }

  private async readMetaSnapshotFields(
    accountId: string,
  ): Promise<{ lastSyncAt?: number; backupCount?: number }> {
    const meta = await this.inspectLocalMetaReadOnly(accountId).catch(() => null)
    if (!meta || meta.kind !== 'ok') return {}
    return {
      ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
      backupCount: meta.backupCount,
    }
  }

  private async executeCreate(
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
            backupCount: meta.backupCount,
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
            backupCount: meta.backupCount,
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
            backupCount: meta.backupCount,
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

    let candidateMasterKey: Uint8Array
    try {
      candidateMasterKey = decodeRecoveryCode(recoveryCode)
    } catch {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: false,
        ...metaFields,
        problem: 'key',
      })
    }

    try {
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
            hasKey: false,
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
            hasKey: false,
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
              hasKey: false,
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
            hasKey: false,
            ...metaFields,
            problem: 'key',
          })
        }
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: false,
          ...metaFields,
          problem: telemetry.backendFailure ?? classifyBackendError(error, op.abort.signal),
        })
      }

      if (!verified) {
        return this.issueSnapshot(opGen, accountId, true, {
          state: 'error',
          hasKey: false,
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
        await ensurePrivateDir(this.deps.profile, this.syncDir())
        await manager.importRecoveryCode(recoveryCode)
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
    } finally {
      candidateMasterKey.fill(0)
    }
  }

  private async executeSyncNow(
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

    if (inspectedKey.kind === 'missing') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'no-key',
        hasKey: false,
        ...(meta.kind === 'ok'
          ? {
              ...(meta.lastSyncAt !== undefined ? { lastSyncAt: meta.lastSyncAt } : {}),
              backupCount: meta.backupCount,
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
              backupCount: meta.backupCount,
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
      backupCount: meta.backupCount,
    }

    const deviceId = await this.resolveDeviceId(accountId, opGen)
    if (!deviceId) {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...initialMeta,
        problem: 'storage',
      })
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
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...initialMeta,
        problem,
      })
    }

    const telemetry: RunTelemetry = {
      cancelled: false,
      applyError: null,
      storageError: null,
      backendFailure: null,
      unresolvedPutFailures: new Map(),
    }
    let result: Awaited<ReturnType<ConfigSyncManager['sync']>>
    try {
      const rawBackend = this.deps.backend(deviceId, accountId, op.abort.signal)
      const guardedBackend = this.createGuardedBackend(
        rawBackend,
        accountId,
        opGen,
        op.abort.signal,
        telemetry,
      )
      const manager = this.createManager(
        accountId,
        deviceId,
        opGen,
        op.abort.signal,
        guardedBackend,
        telemetry,
      )
      op.manager = manager
      result = await manager.sync({ acceptGenerationReset: false })
    } catch (error) {
      if (error instanceof CipherUnavailableError) throw error
      if (
        telemetry.cancelled ||
        error instanceof SyncCancelledError ||
        op.abort.signal.aborted ||
        !this.isAlive(opGen, accountId)
      ) {
        throw new SyncCancelledError()
      }
      const updatedMeta = await this.readMetaSnapshotFields(accountId)
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...initialMeta,
        ...updatedMeta,
        problem: telemetry.backendFailure ?? classifyBackendError(error, op.abort.signal),
      })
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
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'no-key',
        hasKey: false,
        ...finalMeta,
        problem: 'key',
      })
    }
    if (result.status === 'pro_required') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...finalMeta,
        pulled: result.pulled,
        pushed: result.pushed,
        problem: 'permissions',
      })
    }
    if (result.status === 'generation_mismatch') {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...finalMeta,
        pulled: result.pulled,
        pushed: result.pushed,
        problem: 'generation',
      })
    }
    if (result.status === 'error') {
      if (telemetry.storageError instanceof CipherUnavailableError) {
        throw telemetry.storageError
      }
      let problem: WireSyncProblem
      if (telemetry.applyError) {
        problem = isPermissionErrno(telemetry.applyError) ? 'permissions' : 'storage'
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
      }
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...finalMeta,
        problem,
      })
    }

    // Never report a fake success if push retries exhausted on 412 conflict or quota_exceeded.
    if (telemetry.unresolvedPutFailures.size > 0) {
      const reasons = [...telemetry.unresolvedPutFailures.values()]
      const problem: WireSyncProblem = reasons.includes('generation')
        ? 'generation'
        : reasons.includes('permissions')
          ? 'permissions'
          : reasons.includes('conflict')
            ? 'conflict'
            : reasons[0]!
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...finalMeta,
        pulled: result.pulled,
        pushed: result.pushed,
        problem,
      })
    }

    if (result.conflicts.length > 0) {
      return this.issueSnapshot(opGen, accountId, true, {
        state: 'error',
        hasKey: true,
        ...finalMeta,
        pulled: result.pulled,
        pushed: result.pushed,
        problem: 'conflict',
      })
    }

    return this.issueSnapshot(opGen, accountId, true, {
      state: 'ready',
      hasKey: true,
      ...finalMeta,
      pulled: result.pulled,
      pushed: result.pushed,
    })
  }

  private createManager(
    accountId: string,
    deviceId: string,
    opGen: number,
    signal: AbortSignal,
    guardedBackend: SyncStorageBackend,
    telemetry: RunTelemetry,
  ): ConfigSyncManager {
    return new ConfigSyncManager({
      accountId,
      deviceId,
      dataDir: this.accountDataDir(accountId),
      keyStore: this.createGuardedKeyStore(accountId, opGen, telemetry),
      backend: guardedBackend,
      adapter: this.createSafeAdapter(accountId, opGen, signal, telemetry),
      enabledDomains: ['settings'],
      optionalDomains: {
        botPersonas: false,
        routines: false,
        sshBookmarks: false,
        modelProviders: false,
      },
      requireExecutableGate: true,
      isSyncEnabled: () => !signal.aborted && this.isAlive(opGen, accountId),
      now: this.now,
    })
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

  async handle(data: unknown): Promise<WireSyncSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const req = parseRequest(data)
    if (req.action === 'syncStatus') {
      return this.handleStatus()
    }
    return this.runMutation(req)
  }
}
