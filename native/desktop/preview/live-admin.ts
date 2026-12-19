// Live admin settings service for GPUI --live mode (`Harnesses`, `Permissions`,
// `Storage`, and `Artifacts` settings sections).
// Connects strictly to `agents.detectedPrograms`, `projectConfig.consents`,
// `projectConfig.allow`, `projectConfig.reset`, `artifacts.consents`, `artifacts.revokeConsent`,
// `sessions.archivedStats`, and controlled `storage-cleanup` (regenerable caches
// inside the locked GPUI profile only) with isolated per-branch requests, opaque
// folder handles, whitelist field projection, two-step confirmation + host
// re-verification before grant/revocation/reset/cache cleanup.
import { createHash } from 'node:crypto'
import type { ArchivedSessionsStats, HostEvent, ProjectConfigConsentRow } from '@shared/agent-host'
import { isHarnessId } from '@shared/agents'
import {
  isConsentCapability,
  type ArtifactConsentRow,
  type ConsentCapability,
} from '@shared/artifact-capabilities'
import { ARTIFACT_ID } from '@shared/artifacts'
import {
  AdminStorageController,
  type AdminStorageFactory,
  type AdminStorageOptions,
  type GpuiCleanableStorageCategoryId,
  type StorageFactoryInput,
  type WireStorageCategory,
  type WireStorageCleanErrorCode,
  type WireStorageCleanItem,
  type WireStorageCleanResult,
  type WireStorageDisabledReason,
  type WireStorageScan,
} from './live-admin-storage'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

export type {
  AdminStorageFactory,
  AdminStorageOptions,
  GpuiCleanableStorageCategoryId,
  StorageFactoryInput,
  WireStorageCategory,
  WireStorageCleanErrorCode,
  WireStorageCleanItem,
  WireStorageCleanResult,
  WireStorageDisabledReason,
  WireStorageScan,
}

export interface AdminServiceOptions extends AdminStorageOptions {
  /** Granted by the local desktop runtime only, never by request data. */
  localProjectApproval?: boolean
}

const MAX_HARNESSES = 100
const MAX_CONSENTS = 200
const MAX_STORAGE_PROJECTS = 20
const MAX_NAME_CHARS = 80
const MAX_TITLE_CHARS = 120
const MAX_LABEL_CHARS = 80
const MAX_AGENT_CHARS = 80
const MAX_HANDLE_CHARS = 32

const READ_KEYS = new Set(['action'])
const MUTATION_KEYS = new Set(['action', 'id', 'confirmed', 'expectedRevision'])
const STORAGE_CLEAN_KEYS = new Set([
  'action',
  'categories',
  'confirmed',
  'expectedRevision',
  'expectedBytes',
  'expectedFileCount',
])
const HANDLE_RE = /^pc_[0-9a-f]{16}$/
const ALLOWED_CONSENT_STATUSES = new Set(['allowed', 'skipped', 'mixed'] as const)

export type WireProjectConsentStatus = 'allowed' | 'skipped' | 'mixed'

export interface WireProjectConsent {
  id: string
  name: string
  folderHint: string
  status: WireProjectConsentStatus
  all: boolean
  allowedCount: number
  skippedCount: number
  harnesses: string[]
  hasMcp: boolean
}

export interface WireArtifactConsent {
  id: string
  title: string
  projectLabel: string
  capabilities: ConsentCapability[]
  agent: string | null
}

export interface WireStorageProject {
  label: string
  total: number
  topLevel: number
}

export interface WireArchivedStats {
  total: number
  topLevel: number
  lastUserStartedAt: number | null
  projectCount: number
  projects: WireStorageProject[]
  botMainChats: number
  botWorkSessions: number
}

export type WireAdminResponse =
  | { action: 'harnesses'; programs: string[] }
  | { action: 'projectConsents'; revision: number; items: WireProjectConsent[] }
  | {
      action: 'resetProjectConsent' | 'allowProjectConsent'
      revision: number
      items: WireProjectConsent[]
    }
  | { action: 'artifactConsents'; revision: number; items: WireArtifactConsent[] }
  | { action: 'revokeArtifactConsent'; revision: number; items: WireArtifactConsent[] }
  | { action: 'storageStats'; stats: WireArchivedStats }
  | { action: 'storageScan'; revision: number; scan: WireStorageScan }
  | {
      action: 'storageClean'
      revision: number
      result: WireStorageCleanResult
      scan: WireStorageScan
    }

type ParsedRequest =
  | { action: 'harnesses' }
  | { action: 'projectConsents' }
  | { action: 'resetProjectConsent' | 'allowProjectConsent'; id: string; expectedRevision: number }
  | { action: 'artifactConsents' }
  | { action: 'revokeArtifactConsent'; id: string; expectedRevision: number }
  | { action: 'storageStats' }
  | { action: 'storageScan' }
  | {
      action: 'storageClean'
      categories: GpuiCleanableStorageCategoryId[]
      expectedRevision: number
      expectedBytes: number
      expectedFileCount: number
    }

interface BoundProjectConsent {
  folder: string
  item: WireProjectConsent
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasSensitiveMarker(value: string): boolean {
  return /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-|\b(?:bearer|basic)\s+[a-z0-9._~+/=-]{8,}|(?:api[_-]?key|access[_-]?token|secret|password)\s*[:=]/i.test(
    value,
  )
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function requireConfirmed(data: Record<string, unknown>): void {
  if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
    throw new PreviewError('invalid_request')
  }
}

function parseExpectedRevision(data: Record<string, unknown>): number {
  if (!Object.hasOwn(data, 'expectedRevision')) {
    throw new PreviewError('invalid_request')
  }
  const value = data.expectedRevision
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseExpectedNonNegInt(data: Record<string, unknown>, key: string): number {
  if (!Object.hasOwn(data, key)) {
    throw new PreviewError('invalid_request')
  }
  const value = data[key]
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseProjectHandleParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_HANDLE_CHARS ||
    !HANDLE_RE.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseArtifactIdParam(value: unknown): string {
  if (typeof value !== 'string' || !ARTIFACT_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRequest(data: unknown, storage: AdminStorageController): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'harnesses':
    case 'projectConsents':
    case 'artifactConsents':
    case 'storageStats':
    case 'storageScan':
      checkAllowedKeys(data, READ_KEYS)
      return { action: data.action }
    case 'storageClean':
      checkAllowedKeys(data, STORAGE_CLEAN_KEYS)
      requireConfirmed(data)
      return {
        action: 'storageClean',
        categories: storage.parseCategories(data.categories),
        expectedRevision: parseExpectedRevision(data),
        expectedBytes: parseExpectedNonNegInt(data, 'expectedBytes'),
        expectedFileCount: parseExpectedNonNegInt(data, 'expectedFileCount'),
      }
    case 'allowProjectConsent':
    case 'resetProjectConsent':
      checkAllowedKeys(data, MUTATION_KEYS)
      requireConfirmed(data)
      return {
        action: data.action,
        id: parseProjectHandleParam(data.id),
        expectedRevision: parseExpectedRevision(data),
      }
    case 'revokeArtifactConsent':
      checkAllowedKeys(data, MUTATION_KEYS)
      requireConfirmed(data)
      return {
        action: 'revokeArtifactConsent',
        id: parseArtifactIdParam(data.id),
        expectedRevision: parseExpectedRevision(data),
      }
    default:
      throw new PreviewError('invalid_request')
  }
}

function parseNonNegInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('request_failed')
  }
  return value
}

function sanitizeText(raw: unknown, maxChars: number, fallback: string): string {
  if (typeof raw !== 'string') return fallback
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned || hasSensitiveMarker(cleaned)) return fallback
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

function sanitizeOptionalText(raw: unknown, maxChars: number): string | null {
  if (raw === null || raw === undefined) return null
  if (typeof raw !== 'string') throw new PreviewError('request_failed')
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned || hasSensitiveMarker(cleaned)) return null
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

/** Projects a filesystem path to at most its last two safe path segments (never full home/root path). */
function safeFolderHint(rawPath: unknown, fallback: string): string {
  if (typeof rawPath !== 'string') return fallback
  const parts = rawPath
    .split(/[\\/]+/)
    .map((part) =>
      part
        .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
        .trim()
        .replace(/\s+/g, ' '),
    )
    .filter((part) => part.length > 0 && part !== '.' && part !== '..' && !/^[a-zA-Z]:$/.test(part))
  if (parts.length === 0) return fallback
  const tail = parts.slice(-2).join('/')
  if (hasSensitiveMarker(tail)) return fallback
  return tail.length > MAX_LABEL_CHARS ? tail.slice(tail.length - MAX_LABEL_CHARS) : tail
}

function projectHandleOf(folder: string): string {
  const digest = createHash('sha256').update(folder, 'utf8').digest('hex').slice(0, 16)
  return `pc_${digest}`
}

function projectDetectedPrograms(raw: unknown): string[] {
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of raw) {
    if (typeof item !== 'string' || !isHarnessId(item) || item === 'fake-agent') continue
    if (seen.has(item)) continue
    seen.add(item)
    out.push(item)
    if (out.length >= MAX_HARNESSES) break
  }
  return out
}

function projectProjectConsents(raw: unknown): BoundProjectConsent[] {
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const seen = new Set<string>()
  const out: BoundProjectConsent[] = []
  for (const entry of raw) {
    if (!isRecord(entry)) throw new PreviewError('request_failed')
    const row = entry as Partial<ProjectConfigConsentRow>
    if (
      typeof row.folder !== 'string' ||
      row.folder.length === 0 ||
      hasControlOrSurrogate(row.folder)
    ) {
      throw new PreviewError('request_failed')
    }
    if (
      typeof row.status !== 'string' ||
      !ALLOWED_CONSENT_STATUSES.has(row.status as WireProjectConsentStatus)
    ) {
      throw new PreviewError('request_failed')
    }
    if (typeof row.all !== 'boolean' || typeof row.hasMcp !== 'boolean') {
      throw new PreviewError('request_failed')
    }
    const allowedCount = parseNonNegInt(row.allowedCount)
    const skippedCount = parseNonNegInt(row.skippedCount)
    if (!Array.isArray(row.harnesses)) throw new PreviewError('request_failed')
    const harnesses: string[] = []
    const seenHarness = new Set<string>()
    for (const h of row.harnesses) {
      if (typeof h === 'string' && isHarnessId(h) && h !== 'fake-agent' && !seenHarness.has(h)) {
        seenHarness.add(h)
        harnesses.push(h)
      }
    }
    const id = projectHandleOf(row.folder)
    if (seen.has(id)) continue
    seen.add(id)
    const folderHint = safeFolderHint(row.path ?? row.folder, 'project')
    const fallbackName = safeFolderHint(row.folder, 'Project').split('/').pop() ?? 'Project'
    const name = sanitizeText(row.name, MAX_NAME_CHARS, fallbackName)
    out.push({
      folder: row.folder,
      item: {
        id,
        name,
        folderHint,
        status: row.status as WireProjectConsentStatus,
        all: row.all,
        allowedCount,
        skippedCount,
        harnesses,
        hasMcp: row.hasMcp,
      },
    })
    if (out.length >= MAX_CONSENTS) break
  }
  return out
}

function projectArtifactConsents(raw: unknown): WireArtifactConsent[] {
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const seen = new Set<string>()
  const out: WireArtifactConsent[] = []
  for (const entry of raw) {
    if (!isRecord(entry)) throw new PreviewError('request_failed')
    const row = entry as Partial<ArtifactConsentRow>
    if (typeof row.artifactId !== 'string' || !ARTIFACT_ID.test(row.artifactId)) {
      throw new PreviewError('request_failed')
    }
    if (seen.has(row.artifactId)) continue
    seen.add(row.artifactId)
    if (!Array.isArray(row.capabilities)) throw new PreviewError('request_failed')
    const capabilities: ConsentCapability[] = []
    for (const cap of row.capabilities) {
      if (isConsentCapability(cap) && !capabilities.includes(cap)) {
        capabilities.push(cap)
      }
    }
    const title = sanitizeText(row.title, MAX_TITLE_CHARS, 'Untitled artifact')
    const projectLabel = safeFolderHint(row.project, 'project')
    const agent = capabilities.includes('sample')
      ? sanitizeOptionalText(row.agent, MAX_AGENT_CHARS)
      : null
    out.push({
      id: row.artifactId,
      title,
      projectLabel,
      capabilities,
      agent,
    })
    if (out.length >= MAX_CONSENTS) break
  }
  return out
}

function projectArchivedStats(raw: unknown): WireArchivedStats {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const stats = raw as Partial<ArchivedSessionsStats>
  const total = parseNonNegInt(stats.total)
  const topLevel = parseNonNegInt(stats.topLevel)
  const lastUserStartedAt =
    stats.lastUserStartedAt === null || stats.lastUserStartedAt === undefined
      ? null
      : parseNonNegInt(stats.lastUserStartedAt)

  if (!isRecord(stats.byProject) || !isRecord(stats.byProjectTopLevel) || !isRecord(stats.byBot)) {
    throw new PreviewError('request_failed')
  }

  const projectsAll: WireStorageProject[] = []
  for (const [projectPath, countVal] of Object.entries(stats.byProject)) {
    const count = parseNonNegInt(countVal)
    if (count === 0) continue
    const topRaw = Object.hasOwn(stats.byProjectTopLevel, projectPath)
      ? stats.byProjectTopLevel[projectPath]
      : 0
    const top = parseNonNegInt(topRaw)
    projectsAll.push({
      label: safeFolderHint(projectPath, 'project'),
      total: count,
      topLevel: top,
    })
  }
  projectsAll.sort((a, b) => b.total - a.total || a.label.localeCompare(b.label))

  let botMainChats = 0
  let botWorkSessions = 0
  for (const botEntry of Object.values(stats.byBot)) {
    if (!isRecord(botEntry)) throw new PreviewError('request_failed')
    botMainChats += parseNonNegInt(botEntry.mainChats)
    botWorkSessions += parseNonNegInt(botEntry.workSessions)
  }

  return {
    total,
    topLevel,
    lastUserStartedAt,
    projectCount: projectsAll.length,
    projects: projectsAll.slice(0, MAX_STORAGE_PROJECTS),
    botMainChats,
    botWorkSessions,
  }
}

export class AdminService {
  private closed = false
  private readonly localProjectApproval: boolean
  private projectRevision = 0
  private projectByHandle = new Map<string, BoundProjectConsent>()
  private artifactRevision = 0
  private artifactById = new Map<string, WireArtifactConsent>()
  private readonly storage: AdminStorageController

  constructor(
    private readonly ctx: ServiceContext,
    options?: AdminServiceOptions,
  ) {
    this.localProjectApproval = options?.localProjectApproval === true
    this.storage = new AdminStorageController(options)
  }

  async handle(_id: number, _token: number, data: unknown): Promise<WireAdminResponse> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const req = parseRequest(data, this.storage)
    switch (req.action) {
      case 'harnesses': {
        const raw = await this.ctx.port.request('agents.detectedPrograms', undefined)
        return { action: 'harnesses', programs: projectDetectedPrograms(raw) }
      }
      case 'projectConsents':
        return this.loadProjectConsents('projectConsents')
      case 'allowProjectConsent':
      case 'resetProjectConsent':
        return this.changeProjectConsent(req.action, req.id, req.expectedRevision)
      case 'artifactConsents':
        return this.loadArtifactConsents('artifactConsents')
      case 'revokeArtifactConsent':
        return this.revokeArtifactConsent(req.id, req.expectedRevision)
      case 'storageStats': {
        const raw = await this.ctx.port.request('sessions.archivedStats', undefined)
        return { action: 'storageStats', stats: projectArchivedStats(raw) }
      }
      case 'storageScan': {
        const { revision, scan } = await this.storage.scan(this.ctx.profile)
        return { action: 'storageScan', revision, scan }
      }
      case 'storageClean': {
        const { revision, result, scan } = await this.storage.clean(
          this.ctx.profile,
          req.categories,
          {
            expectedRevision: req.expectedRevision,
            expectedBytes: req.expectedBytes,
            expectedFileCount: req.expectedFileCount,
          },
        )
        return { action: 'storageClean', revision, result, scan }
      }
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'projectConfig.consentsChanged' && this.projectRevision > 0) {
      this.projectRevision += 1
      this.ctx.emit(0, { action: 'changed', branch: 'projectConsents' })
    } else if (event.type === 'artifacts.consentsChanged' && this.artifactRevision > 0) {
      this.artifactRevision += 1
      this.ctx.emit(0, { action: 'changed', branch: 'artifactConsents' })
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.projectByHandle.clear()
    this.artifactById.clear()
    this.storage.close()
  }

  private async loadProjectConsents<
    T extends 'projectConsents' | 'resetProjectConsent' | 'allowProjectConsent',
  >(action: T): Promise<{ action: T; revision: number; items: WireProjectConsent[] }> {
    const raw = await this.ctx.port.request('projectConfig.consents', undefined)
    const bound = projectProjectConsents(raw)
    if (this.closed) throw new PreviewError('operation_restricted')
    this.projectByHandle.clear()
    for (const entry of bound) {
      this.projectByHandle.set(entry.item.id, entry)
    }
    this.projectRevision += 1
    return {
      action,
      revision: this.projectRevision,
      items: bound.map((entry) => entry.item),
    }
  }

  private async changeProjectConsent(
    action: 'resetProjectConsent' | 'allowProjectConsent',
    handle: string,
    expectedRevision: number,
  ) {
    const grant = action === 'allowProjectConsent'
    if (grant && !this.localProjectApproval) throw new PreviewError('operation_restricted')
    if (this.projectRevision === 0 || expectedRevision !== this.projectRevision) {
      throw new PreviewError('conflict')
    }
    const known = this.projectByHandle.get(handle)
    if (!known) throw new PreviewError('not_found')
    if (grant && known.item.status === 'allowed') throw new PreviewError('conflict')

    // Re-read from host and verify the exact same folder consent still exists before mutating.
    const liveRaw = await this.ctx.port.request('projectConfig.consents', undefined)
    const liveBound = projectProjectConsents(liveRaw)
    if (this.closed) throw new PreviewError('operation_restricted')
    const liveMatch = liveBound.find(
      (entry) => entry.item.id === handle && entry.folder === known.folder,
    )
    if (!liveMatch) {
      this.projectByHandle.clear()
      for (const entry of liveBound) this.projectByHandle.set(entry.item.id, entry)
      this.projectRevision += 1
      throw new PreviewError('not_found')
    }

    if (
      expectedRevision !== this.projectRevision ||
      this.projectByHandle.get(handle) !== known ||
      JSON.stringify(liveMatch.item) !== JSON.stringify(known.item)
    ) {
      throw new PreviewError('conflict')
    }
    // Consume the reviewed snapshot before dispatch so concurrent requests cannot reuse it.
    this.projectByHandle.clear()
    if (grant) {
      await this.ctx.port.request('projectConfig.allow', { folder: liveMatch.folder })
    } else {
      await this.ctx.port.request('projectConfig.reset', { folder: liveMatch.folder })
    }
    return this.loadProjectConsents(action)
  }

  private async loadArtifactConsents<T extends 'artifactConsents' | 'revokeArtifactConsent'>(
    action: T,
  ): Promise<{ action: T; revision: number; items: WireArtifactConsent[] }> {
    const raw = await this.ctx.port.request('artifacts.consents', undefined)
    const items = projectArtifactConsents(raw)
    if (this.closed) throw new PreviewError('operation_restricted')
    this.artifactById.clear()
    for (const item of items) {
      this.artifactById.set(item.id, item)
    }
    this.artifactRevision += 1
    return {
      action,
      revision: this.artifactRevision,
      items,
    }
  }

  private async revokeArtifactConsent(
    artifactId: string,
    expectedRevision: number,
  ): Promise<{ action: 'revokeArtifactConsent'; revision: number; items: WireArtifactConsent[] }> {
    if (this.artifactRevision === 0 || expectedRevision !== this.artifactRevision) {
      throw new PreviewError('conflict')
    }
    const known = this.artifactById.get(artifactId)
    if (!known) throw new PreviewError('not_found')

    // Re-read from host and verify the exact same artifact consent still exists before revoking.
    const liveRaw = await this.ctx.port.request('artifacts.consents', undefined)
    const liveItems = projectArtifactConsents(liveRaw)
    if (this.closed) throw new PreviewError('operation_restricted')
    const liveMatch = liveItems.find((item) => item.id === known.id)
    if (!liveMatch) {
      this.artifactById.clear()
      for (const item of liveItems) this.artifactById.set(item.id, item)
      this.artifactRevision += 1
      throw new PreviewError('not_found')
    }

    // The same artifact can be granted additional capabilities while the
    // confirmation is open. Only revoke the single snapshot that was shown.
    if (
      this.artifactRevision !== expectedRevision ||
      this.artifactById.get(artifactId) !== known ||
      JSON.stringify(liveMatch) !== JSON.stringify(known)
    ) {
      throw new PreviewError('conflict')
    }
    this.artifactById.clear()
    await this.ctx.port.request('artifacts.revokeConsent', { id: liveMatch.id })
    return this.loadArtifactConsents('revokeArtifactConsent')
  }
}
