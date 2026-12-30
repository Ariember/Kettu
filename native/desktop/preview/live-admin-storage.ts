// Controlled storage scanner and safe regenerable-cache cleaner for GPUI --live mode.
// Reuses `src/host-services/storage-cleanup.ts` strictly bound to the locked GPUI
// isolated profile (`Oinas` or `Oinas Dev` with regular `gpui-lock.sqlite`).
// Security invariants:
// 1. Never accepts any filesystem path from wire requests; profile comes only from ServiceContext.
// 2. Rejects symlinks, relative paths, missing profile lock files, and reserved Kettu profiles.
// 3. Only enable rotated journal cleanup and online index rebuild when their
//    actual owners are bound to this local profile. Never clean updates or history.
// 4. Re-verifies profile containment and live scan state before cleanup; never leaks raw errors.
import { lstat, realpath } from 'node:fs/promises'
import { homedir } from 'node:os'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import { DESKTOP_DEV_PROFILE_DIR, DESKTOP_PROFILE_DIR } from '@shared/storage'
import {
  parseCleanableCategories,
  type CleanableStorageCategoryId,
  type StorageCategoryId,
  type StorageCategoryStats,
  type StorageCleanItemResult,
  type StorageCleanResult,
  type StorageScanResult,
} from '@shared/storage-cleanup'
import { version as PACKAGE_VERSION } from '../../../package.json'
import { isInside, samePath } from '../../../src/agent-host/paths'
import type { AdminStorage } from '../../../src/host-services/host-admin'
import { createStorageCleanupService } from '../../../src/host-services/storage-cleanup'
import type { LiveDiagnostics } from './live-diagnostics'
import { PreviewError } from './protocol'

export const GPUI_PROFILE_LOCK_FILE = 'gpui-lock.sqlite'

/** Sanitized category names. Runtime ownership is checked separately. */
export const GPUI_CLEANABLE_STORAGE_CATEGORIES = ['caches', 'rotatedLogs', 'searchIndex'] as const
export type GpuiCleanableStorageCategoryId = (typeof GPUI_CLEANABLE_STORAGE_CATEGORIES)[number]

interface StorageOwner {
  readonly profile: string
  readonly journal?: Pick<LiveDiagnostics, 'withRotatedLogs' | 'journalState'>
  readonly rebuildSearchIndex?: () => Promise<void>
}

function enabled(id: StorageCategoryId, owner?: StorageOwner): boolean {
  return (
    id === 'caches' ||
    (id === 'rotatedLogs' && owner?.journal?.journalState === 'available') ||
    (id === 'searchIndex' && !!owner?.rebuildSearchIndex)
  )
}

const DISPLAY_ORDER: readonly StorageCategoryId[] = [
  'rotatedLogs',
  'caches',
  'staleUpdates',
  'searchIndex',
  'threads',
]

export type WireStorageDisabledReason =
  | 'no_process_log_dir'
  | 'recording'
  | 'no_updater_owner'
  | 'no_online_index_rebuild'
  | 'protected_history'

export type WireStorageCleanErrorCode = 'permission_denied' | 'busy' | 'cleanup_failed'

export interface WireStorageCategory {
  id: StorageCategoryId
  bytes: number
  fileCount: number
  protected: boolean
  cleanable: boolean
  rebuilds: boolean
  obsoleteFileCount: number
  disabledReason: WireStorageDisabledReason | null
}

export interface WireStorageScan {
  scannedAt: number
  totalBytes: number
  cleanableBytes: number
  protectedBytes: number
  unavailableBytes: number
  categories: WireStorageCategory[]
}

export interface WireStorageCleanItem {
  id: CleanableStorageCategoryId
  beforeBytes: number
  afterBytes: number
  freedBytes: number
  removedFiles: number
  ok: boolean
  partial: boolean
  errorCode: WireStorageCleanErrorCode | null
}

export interface WireStorageCleanResult {
  cleanedAt: number
  freedBytes: number
  removedFiles: number
  partialFailure: boolean
  items: WireStorageCleanItem[]
}

export interface StorageFactoryInput {
  userDataPath: string
  platform: Platform
  currentVersion: string
  now: () => number
  rotatedJournal?: boolean
  rebuildSearchIndex?: () => Promise<void>
}

export type AdminStorageFactory = (input: StorageFactoryInput) => AdminStorage

export interface AdminStorageOptions {
  /** Test/host injection hook; defaults to `createStorageCleanupService` in cache-only mode. */
  storageFactory?: AdminStorageFactory
  /** Provided by the local desktop at startup. Never constructed from a request. */
  storageOwner?: StorageOwner
  platform?: Platform
  currentVersion?: string
  now?: () => number
  /** Extra reserved roots to block in addition to standard Kettu profile directories. */
  reservedRoots?: readonly string[]
}

function appDataDir(platform: Platform): string {
  if (platform === 'win32') {
    return process.env.APPDATA ?? path.join(homedir(), 'AppData/Roaming')
  }
  if (platform === 'darwin') return path.join(homedir(), 'Library/Application Support')
  return process.env.XDG_CONFIG_HOME ?? path.join(homedir(), '.config')
}

async function canonicalAllowMissing(target: string): Promise<string> {
  try {
    return await realpath(target)
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code
    const parent = path.dirname(target)
    if (code !== 'ENOENT' || parent === target) throw error
    return path.join(await canonicalAllowMissing(parent), path.basename(target))
  }
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function isAbsoluteForPlatform(value: string, platform: Platform): boolean {
  return platform === 'win32' ? path.win32.isAbsolute(value) : path.posix.isAbsolute(value)
}

function parseNonNegInt(
  value: unknown,
  fallbackError: 'request_failed' | 'cleanup_failed',
): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError(fallbackError)
  }
  return value
}

/**
 * Verifies `rawProfile` names an existing, non-symlink, locked GPUI isolated profile directory
 * outside reserved upstream Kettu profile roots, and returns its canonical path.
 */
export async function resolveControlledProfile(
  rawProfile: unknown,
  platform: Platform = process.platform,
  extraReservedRoots: readonly string[] = [],
): Promise<string> {
  if (
    typeof rawProfile !== 'string' ||
    rawProfile.length === 0 ||
    hasControlOrSurrogate(rawProfile) ||
    !isAbsoluteForPlatform(rawProfile, platform) ||
    rawProfile.split(/[\\/]+/).includes('..')
  ) {
    throw new PreviewError('operation_restricted')
  }

  let profileStat
  try {
    profileStat = await lstat(rawProfile)
  } catch {
    throw new PreviewError('operation_restricted')
  }
  if (profileStat.isSymbolicLink() || !profileStat.isDirectory()) {
    throw new PreviewError('operation_restricted')
  }

  let canonicalProfile: string
  try {
    canonicalProfile = await realpath(rawProfile)
  } catch {
    throw new PreviewError('operation_restricted')
  }

  // Reject symlinked/junctioned ancestor segments as well as redirected leaf directories.
  if (!samePath(canonicalProfile, path.resolve(rawProfile), platform)) {
    throw new PreviewError('operation_restricted')
  }

  const name = path.basename(canonicalProfile)
  if (name !== DESKTOP_PROFILE_DIR && name !== DESKTOP_DEV_PROFILE_DIR) {
    throw new PreviewError('operation_restricted')
  }

  const baseAppData = appDataDir(platform)
  const reserved: string[] = [
    path.join(baseAppData, 'Kettu'),
    path.join(baseAppData, 'Kettu Dev'),
    ...extraReservedRoots,
  ]
  const envUserData = process.env.KETTU_USER_DATA?.trim()
  if (envUserData) reserved.push(path.resolve(envUserData))

  for (const reservedPath of reserved) {
    const resolvedReserved = path.resolve(reservedPath)
    let canonicalReserved = resolvedReserved
    try {
      canonicalReserved = await canonicalAllowMissing(resolvedReserved)
    } catch {
      // Keep the resolved fallback so a reserved root check is never skipped on stat errors.
    }
    for (const root of [resolvedReserved, canonicalReserved]) {
      if (
        samePath(canonicalProfile, root, platform) ||
        isInside(canonicalProfile, root, platform)
      ) {
        throw new PreviewError('operation_restricted')
      }
    }
  }

  // Confirm the profile holds the GPUI lock file as a regular non-symlink file inside the profile.
  const lockPath = path.join(canonicalProfile, GPUI_PROFILE_LOCK_FILE)
  let lockStat
  try {
    lockStat = await lstat(lockPath)
  } catch {
    throw new PreviewError('operation_restricted')
  }
  if (lockStat.isSymbolicLink() || !lockStat.isFile() || lockStat.nlink !== 1) {
    throw new PreviewError('operation_restricted')
  }
  let canonicalLock: string
  try {
    canonicalLock = await realpath(lockPath)
  } catch {
    throw new PreviewError('operation_restricted')
  }
  if (
    !isInside(canonicalLock, canonicalProfile, platform) ||
    !samePath(path.dirname(canonicalLock), canonicalProfile, platform)
  ) {
    throw new PreviewError('operation_restricted')
  }

  return canonicalProfile
}

/**
 * Validates requested cleanup categories against both upstream cleanable IDs and the
 * available local cleanup services.
 */
export function parseGpuiCleanCategories(
  raw: unknown,
  owner?: StorageOwner,
): GpuiCleanableStorageCategoryId[] {
  const valid = parseCleanableCategories(raw)
  if (!valid) throw new PreviewError('invalid_request')
  for (const id of valid) {
    if (!enabled(id, owner)) {
      throw new PreviewError('operation_restricted')
    }
  }
  return valid as GpuiCleanableStorageCategoryId[]
}

function disabledReasonFor(
  id: StorageCategoryId,
  owner?: StorageOwner,
): WireStorageDisabledReason | null {
  switch (id) {
    case 'caches':
      return null
    case 'rotatedLogs':
      return owner?.journal?.journalState === 'recording' ? 'recording' : 'no_process_log_dir'
    case 'staleUpdates':
      return 'no_updater_owner'
    case 'searchIndex':
      return 'no_online_index_rebuild'
    case 'threads':
      return 'protected_history'
  }
}

export function projectStorageScan(raw: unknown, owner?: StorageOwner): WireStorageScan {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const scan = raw as Partial<StorageScanResult>
  const scannedAt = parseNonNegInt(scan.scannedAt, 'request_failed')
  if (!Array.isArray(scan.categories)) throw new PreviewError('request_failed')

  const byId = new Map<StorageCategoryId, StorageCategoryStats>()
  for (const entry of scan.categories) {
    if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) {
      throw new PreviewError('request_failed')
    }
    const cat = entry as Partial<StorageCategoryStats>
    if (
      typeof cat.id !== 'string' ||
      !DISPLAY_ORDER.includes(cat.id as StorageCategoryId) ||
      byId.has(cat.id as StorageCategoryId)
    ) {
      throw new PreviewError('request_failed')
    }
    byId.set(cat.id as StorageCategoryId, cat as StorageCategoryStats)
  }

  const categories: WireStorageCategory[] = []
  let cleanableBytes = 0
  let protectedBytes = 0
  let unavailableBytes = 0

  for (const id of DISPLAY_ORDER) {
    const rawCat = byId.get(id)
    if (!rawCat) throw new PreviewError('request_failed')
    const bytes = parseNonNegInt(rawCat.bytes, 'request_failed')
    const fileCount = parseNonNegInt(rawCat.fileCount, 'request_failed')
    const obsoleteFileCount =
      rawCat.obsoleteFileCount === undefined
        ? 0
        : parseNonNegInt(rawCat.obsoleteFileCount, 'request_failed')
    const isProtected = id === 'threads'
    const isCleanable = enabled(id, owner)
    const rebuilds = id === 'searchIndex'
    const disabledReason = isCleanable ? null : disabledReasonFor(id, owner)

    if (isProtected) protectedBytes += bytes
    else if (isCleanable) cleanableBytes += bytes
    else unavailableBytes += bytes

    categories.push({
      id,
      bytes,
      fileCount,
      protected: isProtected,
      cleanable: isCleanable,
      rebuilds,
      obsoleteFileCount,
      disabledReason,
    })
  }

  return {
    scannedAt,
    totalBytes: cleanableBytes + protectedBytes + unavailableBytes,
    cleanableBytes,
    protectedBytes,
    unavailableBytes,
    categories,
  }
}

function classifyCleanItemError(rawError: unknown): WireStorageCleanErrorCode {
  if (typeof rawError !== 'string') return 'cleanup_failed'
  if (/\b(?:EACCES|EPERM)\b|permission denied|operation not permitted/i.test(rawError)) {
    return 'permission_denied'
  }
  if (/\bEBUSY\b|resource busy|locked/i.test(rawError)) {
    return 'busy'
  }
  return 'cleanup_failed'
}

export function projectStorageCleanResult(
  raw: unknown,
  requested: readonly GpuiCleanableStorageCategoryId[],
  owner?: StorageOwner,
): { result: WireStorageCleanResult; scan: WireStorageScan } {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new PreviewError('cleanup_failed')
  }
  const clean = raw as Partial<StorageCleanResult>
  const cleanedAt = parseNonNegInt(clean.cleanedAt, 'cleanup_failed')
  if (!Array.isArray(clean.items)) throw new PreviewError('cleanup_failed')

  const requestedSet = new Set<string>(requested)
  const seen = new Set<string>()
  const items: WireStorageCleanItem[] = []
  let freedBytes = 0
  let removedFiles = 0
  let partialFailure = false

  for (const entry of clean.items) {
    if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) {
      throw new PreviewError('cleanup_failed')
    }
    const item = entry as Partial<StorageCleanItemResult>
    if (typeof item.id !== 'string' || !requestedSet.has(item.id) || seen.has(item.id)) {
      throw new PreviewError('cleanup_failed')
    }
    if (typeof item.ok !== 'boolean') throw new PreviewError('cleanup_failed')
    seen.add(item.id)
    const beforeBytes = parseNonNegInt(item.beforeBytes, 'cleanup_failed')
    const afterBytes = parseNonNegInt(item.afterBytes, 'cleanup_failed')
    const itemFreed = parseNonNegInt(item.freedBytes, 'cleanup_failed')
    const itemRemoved = parseNonNegInt(item.removedFiles, 'cleanup_failed')
    // A successful online rebuild leaves a valid, usually nonempty database.
    const partial = item.ok && item.id !== 'searchIndex' && beforeBytes > 0 && afterBytes > 0
    const errorCode = item.ok ? null : classifyCleanItemError(item.error)

    if (!item.ok || partial) partialFailure = true
    freedBytes += itemFreed
    removedFiles += itemRemoved

    items.push({
      id: item.id as CleanableStorageCategoryId,
      beforeBytes,
      afterBytes,
      freedBytes: itemFreed,
      removedFiles: itemRemoved,
      ok: item.ok,
      partial,
      errorCode,
    })
  }

  if (items.length !== requested.length) {
    throw new PreviewError('cleanup_failed')
  }

  let scan: WireStorageScan
  try {
    scan = projectStorageScan(clean.scan, owner)
    const index = items.find((item) => item.id === 'searchIndex')
    if (
      index?.ok &&
      scan.categories.some((c) => c.id === 'searchIndex' && c.obsoleteFileCount > 0)
    ) {
      index.partial = true
      partialFailure = true
    }
  } catch {
    throw new PreviewError('cleanup_failed')
  }

  return {
    result: {
      cleanedAt,
      freedBytes,
      removedFiles,
      partialFailure,
      items,
    },
    scan,
  }
}

function defaultStorageFactory(input: StorageFactoryInput): AdminStorage {
  // The derived index is rebuilt by its active thread store. Never allow
  // offline deletion, updater caches or maintenance of an unrelated log.
  return createStorageCleanupService({
    userDataPath: input.userDataPath,
    logsDir: () => (input.rotatedJournal ? path.join(input.userDataPath, 'logs') : null),
    ownsRotatedLog: (name) => /^(verbose-)?gpui-\d{4}-\d{2}-\d{2}\.1\.log$/.test(name),
    rebuildSearchIndex: input.rebuildSearchIndex,
    platform: input.platform,
    currentVersion: input.currentVersion,
    now: input.now,
  })
}

export interface StorageCleanExpectation {
  expectedRevision: number
  expectedBytes: number
  expectedFileCount: number
}

export class AdminStorageController {
  private closed = false
  private revision = 0
  private lastScan: WireStorageScan | null = null
  private lastScanProfile: string | null = null
  private cachedStorage: { profile: string; service: AdminStorage } | null = null
  private readonly factory: AdminStorageFactory
  private readonly platform: Platform
  private readonly currentVersion: string
  private readonly now: () => number
  private readonly reservedRoots: readonly string[]
  private readonly owner?: StorageOwner
  private operation = Promise.resolve()

  constructor(options: AdminStorageOptions = {}) {
    this.factory = options.storageFactory ?? defaultStorageFactory
    this.platform = options.platform ?? process.platform
    this.currentVersion = options.currentVersion ?? PACKAGE_VERSION
    this.now = options.now ?? Date.now
    this.reservedRoots = options.reservedRoots ?? []
    this.owner = options.storageOwner
  }

  parseCategories(raw: unknown) {
    return parseGpuiCleanCategories(raw, this.owner)
  }

  private queue<T>(action: () => Promise<T>): Promise<T> {
    const result = this.operation.then(action)
    this.operation = result.then(
      () => undefined,
      () => undefined,
    )
    return result
  }

  scan(rawProfile: unknown) {
    return this.queue(() => this.scanLocked(rawProfile))
  }

  private async scanLocked(
    rawProfile: unknown,
  ): Promise<{ revision: number; scan: WireStorageScan }> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const canonicalProfile = await resolveControlledProfile(
      rawProfile,
      this.platform,
      this.reservedRoots,
    )
    const storage = this.createStorage(canonicalProfile)
    let rawScan: StorageScanResult
    try {
      rawScan = await storage.scan()
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
    const scan = projectStorageScan(rawScan, this.owner)
    if (this.closed) throw new PreviewError('operation_restricted')
    this.lastScan = scan
    this.lastScanProfile = canonicalProfile
    this.revision += 1
    return { revision: this.revision, scan }
  }

  clean(
    rawProfile: unknown,
    categories: readonly GpuiCleanableStorageCategoryId[],
    expectation: StorageCleanExpectation,
  ) {
    return this.queue(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const run = () => this.cleanLocked(rawProfile, categories, expectation)
      if (this.owner?.journal && categories.includes('rotatedLogs')) {
        const canonical = await resolveControlledProfile(
          rawProfile,
          this.platform,
          this.reservedRoots,
        )
        if (!samePath(canonical, this.owner.profile, this.platform))
          throw new PreviewError('operation_restricted')
        return this.owner.journal.withRotatedLogs(this.owner.profile, run)
      }
      return run()
    })
  }

  private async cleanLocked(
    rawProfile: unknown,
    categories: readonly GpuiCleanableStorageCategoryId[],
    expectation: StorageCleanExpectation,
  ): Promise<{ revision: number; result: WireStorageCleanResult; scan: WireStorageScan }> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const validated = this.parseCategories(categories)
    if (
      this.revision === 0 ||
      !this.lastScan ||
      !this.lastScanProfile ||
      expectation.expectedRevision !== this.revision
    ) {
      throw new PreviewError('conflict')
    }

    const previousById = new Map(this.lastScan.categories.map((cat) => [cat.id, cat]))
    let expectedTotalBytes = 0
    let expectedTotalFiles = 0
    for (const id of validated) {
      const known = previousById.get(id)
      if (!known || !known.cleanable) throw new PreviewError('operation_restricted')
      if (known.bytes === 0 && known.fileCount === 0) throw new PreviewError('not_found')
      expectedTotalBytes += known.bytes
      expectedTotalFiles += known.fileCount
    }
    if (
      expectation.expectedBytes !== expectedTotalBytes ||
      expectation.expectedFileCount !== expectedTotalFiles
    ) {
      throw new PreviewError('conflict')
    }

    const canonicalProfile = await resolveControlledProfile(
      rawProfile,
      this.platform,
      this.reservedRoots,
    )
    if (!samePath(canonicalProfile, this.lastScanProfile, this.platform)) {
      this.lastScan = null
      this.lastScanProfile = null
      this.revision += 1
      throw new PreviewError('conflict')
    }
    const storage = this.createStorage(canonicalProfile)

    // Re-scan right before cleanup to verify the confirmed snapshot still matches disk state.
    let liveRaw: StorageScanResult
    try {
      liveRaw = await storage.scan()
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
    const liveScan = projectStorageScan(liveRaw, this.owner)
    if (this.closed) throw new PreviewError('operation_restricted')

    const liveById = new Map(liveScan.categories.map((cat) => [cat.id, cat]))
    for (const id of validated) {
      const known = previousById.get(id)!
      const live = liveById.get(id)
      if (!live || !live.cleanable) {
        this.lastScan = liveScan
        this.revision += 1
        throw new PreviewError('operation_restricted')
      }
      if (live.bytes === 0 && live.fileCount === 0) {
        this.lastScan = liveScan
        this.revision += 1
        throw new PreviewError('not_found')
      }
      if (live.bytes !== known.bytes || live.fileCount !== known.fileCount) {
        this.lastScan = liveScan
        this.revision += 1
        throw new PreviewError('conflict')
      }
    }

    let rawClean: StorageCleanResult
    try {
      rawClean = await storage.clean(validated)
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('cleanup_failed')
    }
    const projected = projectStorageCleanResult(rawClean, validated, this.owner)
    if (this.closed) throw new PreviewError('operation_restricted')

    this.lastScan = projected.scan
    this.lastScanProfile = canonicalProfile
    this.revision += 1
    return {
      revision: this.revision,
      result: projected.result,
      scan: projected.scan,
    }
  }

  close(): void {
    this.closed = true
    this.lastScan = null
    this.lastScanProfile = null
    this.cachedStorage = null
  }

  private createStorage(canonicalProfile: string): AdminStorage {
    if (this.owner && !samePath(this.owner.profile, canonicalProfile, this.platform))
      throw new PreviewError('operation_restricted')
    if (this.cachedStorage && this.cachedStorage.profile === canonicalProfile) {
      return this.cachedStorage.service
    }
    const service = this.factory({
      userDataPath: canonicalProfile,
      platform: this.platform,
      currentVersion: this.currentVersion,
      now: this.now,
      rotatedJournal: !!this.owner?.journal,
      rebuildSearchIndex: this.owner?.rebuildSearchIndex,
    })
    this.cachedStorage = { profile: canonicalProfile, service }
    return service
  }
}
