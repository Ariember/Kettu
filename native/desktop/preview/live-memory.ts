// Live memory service for GPUI --live mode. Connects Settings > Memory (`memory.*`)
// with authorized-project enforcement, bot-layer entry isolation, upstream-aligned
// mutation confirmations, stale-write guards, undo & backendStatus RPCs, and
// credential-free whitelist projection.
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { longer } from '@shared/artifacts'
import { redactLogText } from '@shared/log/process-log'
import {
  isMemoryEntryId,
  MEMORY_BODY_CHARS,
  MEMORY_DESCRIPTION_CHARS,
  MEMORY_TITLE_CHARS,
  type MemoryBackendId,
  type MemoryBackendStatusResponse,
  type MemoryEntry,
  type MemoryLayerBackendState,
  type MemoryLayerBackendStatus,
  type MemoryOverview,
  type MemoryProject,
  type PluginMemoryBackendInfo,
} from '@shared/memory'
import {
  BUILTIN_MEMORY_BACKEND_ID,
  BUILTIN_MEMORY_CAPABILITIES,
  isValidExternalMemoryUrl,
  isValidMemoryBackendId,
  PLUGIN_MEMORY_LIMITS,
} from '@shared/plugin-memory'
import { PortRequestError } from '@shared/port-rpc'
import {
  importSelection,
  authorizeImport,
  projectProviders,
  providerChange,
  changeRouting,
  type ProviderChange,
} from './live-memory-settings'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const DEFAULT_PAGE_LIMIT = 20
const MAX_OFFSET = 10_000
const MAX_PROJECT_NAME_CHARS = 200
const MAX_BACKEND_NAME_CHARS = 80
const MAX_READ_TITLE_CHARS = 200
const MAX_READ_DESCRIPTION_CHARS = 500
const MAX_READ_BODY_CHARS = 16_000
const MAX_SUMMARY_CHARS = 200
const MAX_UNDO_BATCH = 32
const UNDO_ID = /^[0-9a-z]{9}-[0-9a-f]{8}$/

const OVERVIEW_KEYS = new Set(['action'])
const QUERY_KEYS = new Set(['action', 'scope', 'query', 'offset', 'limit'])
const GET_KEYS = new Set(['action', 'scope', 'id'])
const SAVE_KEYS = new Set([
  'action',
  'scope',
  'id',
  'title',
  'description',
  'body',
  'expectedUpdatedAt',
])
const REMOVE_KEYS = new Set(['action', 'scope', 'id', 'confirmed', 'expectedUpdatedAt'])
const MOVE_TO_GLOBAL_KEYS = new Set(['action', 'project', 'id', 'confirmed', 'expectedUpdatedAt'])
const SET_PROVIDER_KEYS = new Set(['action', 'layer', 'backend', 'previous', 'reset', 'confirmed'])
const IMPORT_KEYS = new Set(['action', 'scan', 'global', 'confirmed'])
const QUERY_PROJECTS_KEYS = new Set(['action', 'query', 'offset', 'limit'])
const SET_ENABLED_KEYS = new Set(['action', 'enabled', 'confirmed'])
const UNDO_KEYS = new Set(['action', 'undo', 'undos'])
const BACKEND_STATUS_KEYS = new Set(['action', 'backendId'])

const VALID_LAYER_STATES = new Set<MemoryLayerBackendState>([
  'ready',
  'needs_setup',
  'disabled',
  'error',
  'missing',
])

export type WireMemoryScope = { layer: 'global' } | { layer: 'project'; project: string }

export interface WireMemoryProject {
  path: string
  name: string
  count: number
  countUnknown?: true
}

export interface WireMemoryCapabilities {
  semanticSearch: boolean
  write: boolean
  update: boolean
  delete: boolean
}

export interface WireMemoryLayerStatus {
  backendId: string
  backendName: string
  external: boolean
  overridden: boolean
  state: MemoryLayerBackendState
  capabilities: WireMemoryCapabilities
}

export interface WireMemoryEntry {
  id: string
  title: string
  description: string
  body: string
  createdAt: number
  updatedAt: number
  sourceAgentId: string | null
  sourceKind: 'user' | 'agent' | 'plugin'
  sourceSessionId?: string
  readOnly: boolean
  externalUrl?: string
}

export interface WireMemoryOverviewResult {
  action: 'overview'
  revision: number
  enabled: boolean
  botEnabled?: boolean
  routing: ReturnType<typeof projectProviders>
  globalEntries: WireMemoryEntry[]
  importable: number
  globalCount: number
  projects: WireMemoryProject[]
  layers: {
    global: WireMemoryLayerStatus
    project: WireMemoryLayerStatus
    bot: WireMemoryLayerStatus
  }
}

export interface WireMemoryQueryResult {
  action: 'query'
  revision: number
  scope: WireMemoryScope
  query: string
  offset: number
  limit: number
  items: WireMemoryEntry[]
  hasMore: boolean
  total?: number
  mode?: 'keyword' | 'semantic'
}

export interface WireMemoryGetResult {
  action: 'get'
  revision: number
  scope: WireMemoryScope
  entry: WireMemoryEntry | null
}

export interface WireMemorySaveResult {
  action: 'save'
  revision: number
  scope: WireMemoryScope
  created: boolean
  entry: WireMemoryEntry
}

export interface WireMemoryRemoveResult {
  action: 'remove'
  revision: number
  scope: WireMemoryScope
  id: string
}

export interface WireMemoryMoveToGlobalResult {
  action: 'moveToGlobal'
  revision: number
  fromProject: string
  fromId: string
  entry: WireMemoryEntry
}

export interface WireMemorySetEnabledResult {
  action: 'setEnabled'
  revision: number
  enabled: boolean
}

export type WireMemoryUndoStatus = 'undone' | 'changed' | 'gone'

export interface WireMemoryUndoResult {
  action: 'undo'
  revision: number
  status: WireMemoryUndoStatus
  undo?: string
  results: Array<{ undo: string; status: WireMemoryUndoStatus }>
}

export interface WireMemoryBackendStatusResult {
  action: 'backendStatus'
  revision: number
  backendId: MemoryBackendId
  state: MemoryLayerBackendState
  healthy: boolean
  summary?: string
  counts?: { global?: number; project?: number; bot?: number }
  quota?: { used?: number; limit?: number }
  hasError: boolean
}

export interface WireMemoryChangedEvent {
  event: 'changed'
  revision: number
}

export interface WireMemoryForgottenEvent {
  event: 'forgotten'
  revision: number
  plugin: string
  title: string
  undo: string
}

type ParsedRequest =
  | { action: 'overview' }
  | { action: 'configureProvider'; change: ProviderChange }
  | { action: 'scanImport' }
  | { action: 'applyImport'; scan: number; global: number[] }
  | { action: 'queryProjects'; query: string; offset: number; limit: number }
  | {
      action: 'query'
      scope: WireMemoryScope
      query: string
      offset: number
      limit: number
    }
  | { action: 'get'; scope: WireMemoryScope; id: string }
  | {
      action: 'save'
      scope: WireMemoryScope
      id: string | null
      title: string
      description: string
      body: string
      expectedUpdatedAt?: number
    }
  | {
      action: 'remove'
      scope: WireMemoryScope
      id: string
      expectedUpdatedAt?: number
    }
  | {
      action: 'moveToGlobal'
      project: string
      id: string
      expectedUpdatedAt?: number
    }
  | {
      action: 'setEnabled' | 'setBotEnabled'
      enabled: boolean
    }
  | {
      action: 'undo'
      undos: string[]
      single: boolean
    }
  | {
      action: 'backendStatus'
      backendId: MemoryBackendId
    }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasForbiddenMultilineChars(value: string): boolean {
  // Allow tabs, LF, and CR in body text while rejecting NUL, other controls, and surrogates.
  // eslint-disable-next-line no-control-regex
  return /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u.test(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function parseOptionalTimestamp(value: unknown): number | undefined {
  if (value === undefined) return undefined
  if (!isNonNegativeInt(value)) throw new PreviewError('invalid_request')
  return value
}

function folderBasename(projectPath: string): string {
  const trimmed = projectPath.replace(/[\\/]+$/, '')
  if (!trimmed) return projectPath
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return sep >= 0 ? trimmed.slice(sep + 1) || trimmed : trimmed
}

function sanitizeLine(value: unknown, maxChars: number): string | undefined {
  if (typeof value !== 'string') return undefined
  const normalized = value.replace(/\s+/g, ' ').trim()
  if (!normalized || longer(normalized, maxChars) || hasControlOrSurrogate(normalized)) {
    return undefined
  }
  return normalized
}

function sanitizeDescription(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const normalized = value.replace(/\s*\r?\n\s*/g, ' ').trim()
  if (longer(normalized, maxChars) || hasControlOrSurrogate(normalized)) return null
  return normalized
}

function sanitizeBody(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const normalized = value.replace(/\r\n/g, '\n')
  if (longer(normalized, maxChars) || hasForbiddenMultilineChars(normalized)) return null
  return normalized
}

function parseEntryId(value: unknown): string {
  if (!isMemoryEntryId(value) || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseConfirmed(value: unknown): void {
  if (value !== true) throw new PreviewError('invalid_request')
}

function parseOptionalConfirmed(value: unknown): void {
  if (value !== undefined && value !== true) throw new PreviewError('invalid_request')
}

function parseUndoId(value: unknown): string {
  if (typeof value !== 'string' || !UNDO_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseDraftTitle(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const normalized = value.replace(/\s+/g, ' ').trim()
  if (!normalized) throw new PreviewError('empty_text')
  if (hasControlOrSurrogate(normalized)) throw new PreviewError('invalid_request')
  if (longer(normalized, MEMORY_TITLE_CHARS)) throw new PreviewError('text_too_long')
  return normalized
}

function parseDraftDescription(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const normalized = value.replace(/\s*\r?\n\s*/g, ' ').trim()
  if (hasControlOrSurrogate(normalized)) throw new PreviewError('invalid_request')
  if (longer(normalized, MEMORY_DESCRIPTION_CHARS)) throw new PreviewError('text_too_long')
  return normalized
}

function parseDraftBody(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const normalized = value.replace(/\r\n/g, '\n')
  if (hasForbiddenMultilineChars(normalized)) throw new PreviewError('invalid_request')
  if (longer(normalized, MEMORY_BODY_CHARS)) throw new PreviewError('text_too_long')
  return normalized
}

function isPortRequestErrorLike(error: unknown): error is { code: string; data?: unknown } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (isPortRequestErrorLike(error)) {
    const reason =
      typeof error.data === 'object' && error.data !== null && 'reason' in error.data
        ? (error.data as { reason?: unknown }).reason
        : undefined
    if (
      error.code === 'forbidden' ||
      error.code === 'restricted' ||
      reason === 'memory_read_only' ||
      reason === 'memory_secret'
    ) {
      return 'operation_restricted'
    }
    if (error.code === 'conflict' || reason === 'memory_conflict' || reason === 'memory_full') {
      return 'conflict'
    }
    if (error.code === 'not_found' || reason === 'memory_not_found') {
      return 'not_found'
    }
    if (error.code === 'invalid_params' || reason === 'memory_invalid') {
      return 'invalid_request'
    }
    if (error.code === 'auth_required') return 'auth_required'
    if (error.code === 'busy') return 'session_busy'
    if (
      error.code === 'unavailable' ||
      reason === 'memory_off' ||
      reason === 'memory_unavailable'
    ) {
      return 'request_failed'
    }
  }
  return toSafeErrorCode(error, fallback)
}

function projectEntry(raw: MemoryEntry): WireMemoryEntry | null {
  if (!isRecord(raw)) return null
  if (!isMemoryEntryId(raw.id) || hasControlOrSurrogate(raw.id)) return null
  const title = sanitizeLine(raw.title, MAX_READ_TITLE_CHARS)
  if (!title) return null
  const description = sanitizeDescription(raw.description, MAX_READ_DESCRIPTION_CHARS)
  if (description === null) return null
  const body = sanitizeBody(raw.body, MAX_READ_BODY_CHARS)
  if (body === null) return null
  if (!isNonNegativeInt(raw.createdAt) || !isNonNegativeInt(raw.updatedAt)) return null

  let sourceAgentId: string | null = null
  if (isRecord(raw.source) && typeof raw.source.agentId === 'string') {
    if (isAgentId(raw.source.agentId) && harnessOf(raw.source.agentId) !== 'fake-agent') {
      sourceAgentId = raw.source.agentId
    }
  }
  const sourceKind: WireMemoryEntry['sourceKind'] =
    sourceAgentId !== null
      ? 'agent'
      : isRecord(raw.source) &&
          raw.source.agentId === null &&
          typeof raw.source.sessionId === 'string' &&
          raw.source.sessionId.length > 0
        ? 'plugin'
        : 'user'

  const externalUrl = isValidExternalMemoryUrl(raw.externalUrl) ? raw.externalUrl : undefined
  return {
    id: raw.id,
    title,
    description,
    body,
    createdAt: raw.createdAt,
    updatedAt: raw.updatedAt,
    sourceAgentId,
    sourceKind,
    readOnly: raw.readOnly === true,
    ...(externalUrl !== undefined ? { externalUrl } : {}),
  }
}

function projectBackendStatus(
  backendId: MemoryBackendId,
  raw: MemoryBackendStatusResponse,
  revision: number,
): WireMemoryBackendStatusResult {
  if (!isRecord(raw) || typeof raw.healthy !== 'boolean') {
    throw new PreviewError('request_failed')
  }
  const state: MemoryLayerBackendState =
    typeof raw.state === 'string' && VALID_LAYER_STATES.has(raw.state as MemoryLayerBackendState)
      ? (raw.state as MemoryLayerBackendState)
      : raw.healthy
        ? 'ready'
        : 'error'
  const rawSummary = sanitizeLine(raw.summary, MAX_SUMMARY_CHARS)
  const summary = rawSummary && redactLogText(rawSummary) === rawSummary ? rawSummary : undefined

  let counts: WireMemoryBackendStatusResult['counts']
  if (isRecord(raw.counts)) {
    const projected: NonNullable<WireMemoryBackendStatusResult['counts']> = {}
    if (isNonNegativeInt(raw.counts.global)) projected.global = raw.counts.global
    if (isNonNegativeInt(raw.counts.project)) projected.project = raw.counts.project
    if (isNonNegativeInt(raw.counts.bot)) projected.bot = raw.counts.bot
    if (Object.keys(projected).length > 0) counts = projected
  }

  let quota: WireMemoryBackendStatusResult['quota']
  if (isRecord(raw.quota)) {
    const projected: NonNullable<WireMemoryBackendStatusResult['quota']> = {}
    if (isNonNegativeInt(raw.quota.used)) projected.used = raw.quota.used
    if (isNonNegativeInt(raw.quota.limit)) projected.limit = raw.quota.limit
    if (Object.keys(projected).length > 0) quota = projected
  }

  const hasError =
    (typeof raw.error === 'string' && raw.error.trim().length > 0) ||
    (!raw.healthy && state === 'error')

  return {
    action: 'backendStatus',
    revision,
    backendId,
    state,
    healthy: raw.healthy,
    ...(summary !== undefined ? { summary } : {}),
    ...(counts !== undefined ? { counts } : {}),
    ...(quota !== undefined ? { quota } : {}),
    hasError,
  }
}

function projectLayerStatus(
  raw: MemoryLayerBackendStatus | undefined,
  backends: readonly PluginMemoryBackendInfo[] | undefined,
): WireMemoryLayerStatus {
  if (!isRecord(raw)) {
    return {
      backendId: BUILTIN_MEMORY_BACKEND_ID,
      backendName: BUILTIN_MEMORY_BACKEND_ID,
      external: false,
      overridden: false,
      state: 'ready',
      capabilities: {
        semanticSearch: BUILTIN_MEMORY_CAPABILITIES.semanticSearch,
        write: BUILTIN_MEMORY_CAPABILITIES.write,
        update: BUILTIN_MEMORY_CAPABILITIES.update,
        delete: BUILTIN_MEMORY_CAPABILITIES.delete,
      },
    }
  }

  const backendId = isValidMemoryBackendId(raw.backendId)
    ? raw.backendId
    : BUILTIN_MEMORY_BACKEND_ID
  const external = backendId !== BUILTIN_MEMORY_BACKEND_ID
  const state: MemoryLayerBackendState =
    typeof raw.state === 'string' && VALID_LAYER_STATES.has(raw.state as MemoryLayerBackendState)
      ? (raw.state as MemoryLayerBackendState)
      : external
        ? 'error'
        : 'ready'

  const matchedBackend =
    external && Array.isArray(backends)
      ? backends.find((item) => isRecord(item) && item.id === backendId)
      : undefined
  const backendName = external
    ? (sanitizeLine(matchedBackend?.name, MAX_BACKEND_NAME_CHARS) ?? 'external')
    : BUILTIN_MEMORY_BACKEND_ID

  const rawCaps = isRecord(raw.capabilities) ? raw.capabilities : null
  const capabilities: WireMemoryCapabilities = external
    ? {
        semanticSearch: rawCaps?.semanticSearch === true,
        write: rawCaps?.write === true,
        update: rawCaps?.update === true,
        delete: rawCaps?.delete === true,
      }
    : {
        semanticSearch: BUILTIN_MEMORY_CAPABILITIES.semanticSearch,
        write: BUILTIN_MEMORY_CAPABILITIES.write,
        update: BUILTIN_MEMORY_CAPABILITIES.update,
        delete: BUILTIN_MEMORY_CAPABILITIES.delete,
      }

  return {
    backendId,
    backendName,
    external,
    overridden: raw.overridden === true,
    state,
    capabilities,
  }
}

export class MemoryService {
  private revision = 0
  private closing = false
  private scan: { id: number; fingerprint: string } | undefined
  private scanGeneration = 0

  constructor(private readonly ctx: ServiceContext) {}

  private nextRevision(): number {
    this.revision += 1
    return this.revision
  }

  private authorizeProject(rawPath: unknown): string {
    if (typeof rawPath !== 'string' || !rawPath || hasControlOrSurrogate(rawPath)) {
      throw new PreviewError('invalid_path')
    }
    return this.ctx.project(rawPath)
  }

  private parseScope(raw: unknown): WireMemoryScope {
    if (!isRecord(raw) || typeof raw.layer !== 'string') {
      throw new PreviewError('invalid_request')
    }
    if (raw.layer === 'bot') {
      throw new PreviewError('operation_restricted')
    }
    if (raw.layer === 'global') {
      if (Object.keys(raw).length !== 1) throw new PreviewError('unexpected_field')
      return { layer: 'global' }
    }
    if (raw.layer === 'project') {
      if (Object.keys(raw).some((key) => key !== 'layer' && key !== 'project')) {
        throw new PreviewError('unexpected_field')
      }
      return { layer: 'project', project: this.authorizeProject(raw.project) }
    }
    throw new PreviewError('invalid_request')
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }

    switch (data.action) {
      case 'overview': {
        checkAllowedKeys(data, OVERVIEW_KEYS)
        return { action: 'overview' }
      }

      case 'scanImport': {
        checkAllowedKeys(data, OVERVIEW_KEYS)
        return { action: data.action }
      }
      case 'applyImport': {
        checkAllowedKeys(data, IMPORT_KEYS)
        parseConfirmed(data.confirmed)
        if (
          !isNonNegativeInt(data.scan) ||
          !Array.isArray(data.global) ||
          !data.global.every(isNonNegativeInt)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: data.action, scan: data.scan, global: data.global }
      }
      case 'configureProvider': {
        checkAllowedKeys(data, SET_PROVIDER_KEYS)
        parseOptionalConfirmed(data.confirmed)
        return { action: data.action, change: providerChange(data) }
      }
      case 'queryProjects':
      case 'query': {
        checkAllowedKeys(data, data.action === 'queryProjects' ? QUERY_PROJECTS_KEYS : QUERY_KEYS)
        let query = ''
        if (data.query !== undefined) {
          if (typeof data.query !== 'string') throw new PreviewError('invalid_request')
          const trimmed = data.query.trim()
          if (
            hasControlOrSurrogate(trimmed) ||
            longer(trimmed, PLUGIN_MEMORY_LIMITS.maxQueryChars)
          ) {
            throw new PreviewError('invalid_request')
          }
          query = trimmed
        }
        let offset = 0
        if (data.offset !== undefined) {
          if (!isNonNegativeInt(data.offset) || data.offset > MAX_OFFSET) {
            throw new PreviewError('invalid_request')
          }
          offset = data.offset
        }
        let limit = DEFAULT_PAGE_LIMIT
        if (data.limit !== undefined) {
          if (
            !isNonNegativeInt(data.limit) ||
            data.limit < 1 ||
            data.limit > PLUGIN_MEMORY_LIMITS.maxListLimit
          ) {
            throw new PreviewError('invalid_request')
          }
          limit = data.limit
        }
        if (data.action === 'queryProjects') return { action: data.action, query, offset, limit }
        return { action: 'query', scope: this.parseScope(data.scope), query, offset, limit }
      }

      case 'get': {
        checkAllowedKeys(data, GET_KEYS)
        return {
          action: 'get',
          scope: this.parseScope(data.scope),
          id: parseEntryId(data.id),
        }
      }

      case 'save': {
        checkAllowedKeys(data, SAVE_KEYS)
        const scope = this.parseScope(data.scope)
        const id = data.id === undefined || data.id === null ? null : parseEntryId(data.id)
        const title = parseDraftTitle(data.title)
        const description = parseDraftDescription(data.description)
        const body = parseDraftBody(data.body)
        const expectedUpdatedAt = parseOptionalTimestamp(data.expectedUpdatedAt)
        if (id === null && expectedUpdatedAt !== undefined) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'save',
          scope,
          id,
          title,
          description,
          body,
          ...(expectedUpdatedAt !== undefined ? { expectedUpdatedAt } : {}),
        }
      }

      case 'remove': {
        checkAllowedKeys(data, REMOVE_KEYS)
        parseConfirmed(data.confirmed)
        const scope = this.parseScope(data.scope)
        const id = parseEntryId(data.id)
        const expectedUpdatedAt = parseOptionalTimestamp(data.expectedUpdatedAt)
        return {
          action: 'remove',
          scope,
          id,
          ...(expectedUpdatedAt !== undefined ? { expectedUpdatedAt } : {}),
        }
      }

      case 'moveToGlobal': {
        checkAllowedKeys(data, MOVE_TO_GLOBAL_KEYS)
        parseOptionalConfirmed(data.confirmed)
        const project = this.authorizeProject(data.project)
        const id = parseEntryId(data.id)
        const expectedUpdatedAt = parseOptionalTimestamp(data.expectedUpdatedAt)
        return {
          action: 'moveToGlobal',
          project,
          id,
          ...(expectedUpdatedAt !== undefined ? { expectedUpdatedAt } : {}),
        }
      }

      case 'setBotEnabled':
      case 'setEnabled': {
        checkAllowedKeys(data, SET_ENABLED_KEYS)
        parseOptionalConfirmed(data.confirmed)
        if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
        return { action: data.action, enabled: data.enabled }
      }

      case 'undo': {
        checkAllowedKeys(data, UNDO_KEYS)
        const hasSingle = data.undo !== undefined
        const hasBatch = data.undos !== undefined
        if (hasSingle === hasBatch) throw new PreviewError('invalid_request')
        if (hasSingle) {
          return { action: 'undo', undos: [parseUndoId(data.undo)], single: true }
        }
        if (
          !Array.isArray(data.undos) ||
          data.undos.length === 0 ||
          data.undos.length > MAX_UNDO_BATCH
        ) {
          throw new PreviewError('invalid_request')
        }
        const unique: string[] = []
        const seen = new Set<string>()
        for (const item of data.undos) {
          const parsed = parseUndoId(item)
          if (seen.has(parsed)) continue
          seen.add(parsed)
          unique.push(parsed)
        }
        return { action: 'undo', undos: unique, single: false }
      }

      case 'backendStatus': {
        checkAllowedKeys(data, BACKEND_STATUS_KEYS)
        if (!isValidMemoryBackendId(data.backendId)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'backendStatus', backendId: data.backendId }
      }

      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private projectAuthorizedProjects(rawProjects: unknown): WireMemoryProject[] {
    if (!Array.isArray(rawProjects)) return []
    const out: WireMemoryProject[] = []
    const seen = new Set<string>()
    for (const raw of rawProjects as MemoryProject[]) {
      if (!isRecord(raw) || typeof raw.path !== 'string') continue
      let canonical: string
      try {
        canonical = this.authorizeProject(raw.path)
      } catch {
        continue
      }
      if (seen.has(canonical)) continue
      seen.add(canonical)
      const count = isNonNegativeInt(raw.count) ? raw.count : 0
      const name = sanitizeLine(raw.name, MAX_PROJECT_NAME_CHARS) ?? folderBasename(canonical)
      out.push({
        path: canonical,
        name,
        count,
        ...(raw.countUnknown === true ? { countUnknown: true as const } : {}),
      })
    }
    return out
  }

  private async verifyMutableEntry(
    scope: WireMemoryScope,
    id: string,
    expectedUpdatedAt: number | undefined,
  ): Promise<void> {
    const existing = await this.ctx.port.request('memory.get', { scope, id })
    if (!existing) throw new PreviewError('not_found')
    if (existing.readOnly === true) throw new PreviewError('operation_restricted')
    if (expectedUpdatedAt !== undefined && existing.updatedAt !== expectedUpdatedAt) {
      throw new PreviewError('conflict')
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)

    try {
      switch (req.action) {
        case 'overview': {
          const raw: MemoryOverview = await this.ctx.port.request('memory.overview', undefined)
          if (!isRecord(raw) || typeof raw.enabled !== 'boolean') {
            throw new PreviewError('request_failed')
          }
          const projects = this.projectAuthorizedProjects(raw.projects)
          const importable = isNonNegativeInt(raw.importable) ? raw.importable : 0
          const globalCount = Array.isArray(raw.global) ? raw.global.length : 0
          const response: WireMemoryOverviewResult = {
            action: 'overview',
            revision: this.nextRevision(),
            enabled: raw.enabled,
            ...(typeof raw.botEnabled === 'boolean' ? { botEnabled: raw.botEnabled } : {}),
            routing: projectProviders(raw),
            globalEntries: Array.isArray(raw.global)
              ? raw.global.map(projectEntry).filter((item) => item !== null)
              : [],
            importable,
            globalCount,
            projects,
            layers: {
              global: projectLayerStatus(raw.layers?.global, raw.availableBackends),
              project: projectLayerStatus(raw.layers?.project, raw.availableBackends),
              bot: projectLayerStatus(raw.layers?.bot, raw.availableBackends),
            },
          }
          return response
        }

        case 'queryProjects': {
          const overview = await this.ctx.port.request('memory.overview', undefined)
          const status = projectLayerStatus(overview.layers?.project, overview.availableBackends)
          if (status.external || status.state !== 'ready')
            throw new PreviewError('operation_restricted')
          const projects = this.projectAuthorizedProjects(overview.projects)
          const items: Array<{ project: string; entry: WireMemoryEntry }> = []
          const needle = req.query.toLowerCase()
          // A project owns its entry ids. Don't merge equally named entries across repositories.
          for (const { path, name, count } of projects) {
            if (!count) continue
            const project = this.authorizeProject(path)
            const rows = await this.ctx.port.request('memory.list', {
              scope: { layer: 'project', project },
            })
            if (!Array.isArray(rows)) throw new PreviewError('request_failed')
            const seen = new Set<string>()
            for (const row of rows) {
              const entry = projectEntry(row)
              if (!entry || seen.has(entry.id)) continue
              seen.add(entry.id)
              if (
                needle &&
                ![entry.title, entry.description, entry.body, name].some((part) =>
                  part.toLowerCase().includes(needle),
                )
              )
                continue
              items.push({ project, entry })
            }
          }
          items.sort((a, b) => b.entry.updatedAt - a.entry.updatedAt)
          return {
            action: req.action,
            revision: this.nextRevision(),
            query: req.query,
            items: items.slice(req.offset, req.offset + req.limit),
            total: items.length,
            hasMore: items.length > req.offset + req.limit,
          }
        }

        case 'query': {
          const raw = await this.ctx.port.request('memory.query', {
            scope: req.scope,
            ...(req.query ? { query: req.query } : {}),
            offset: req.offset,
            limit: req.limit,
          })
          if (!isRecord(raw) || !Array.isArray(raw.items) || typeof raw.hasMore !== 'boolean') {
            throw new PreviewError('request_failed')
          }
          const items: WireMemoryEntry[] = []
          const seen = new Set<string>()
          for (const item of raw.items.slice(0, req.limit)) {
            const projected = projectEntry(item)
            if (!projected || seen.has(projected.id)) continue
            seen.add(projected.id)
            items.push(projected)
          }
          const total = isNonNegativeInt(raw.total) ? raw.total : undefined
          const mode = raw.mode === 'keyword' || raw.mode === 'semantic' ? raw.mode : undefined
          const response: WireMemoryQueryResult = {
            action: 'query',
            revision: this.nextRevision(),
            scope: req.scope,
            query: req.query,
            offset: req.offset,
            limit: req.limit,
            items,
            hasMore: raw.hasMore,
            ...(total !== undefined ? { total } : {}),
            ...(mode !== undefined ? { mode } : {}),
          }
          return response
        }

        case 'get': {
          const raw = await this.ctx.port.request('memory.get', {
            scope: req.scope,
            id: req.id,
          })
          const entry = raw === null ? null : projectEntry(raw)
          if (raw !== null && entry === null) throw new PreviewError('request_failed')
          // Follow an attribution only while its originating session remains visible
          // in this connection. Never send a plugin-supplied session key on its own.
          const sourceSessionId = raw?.source?.sessionId
          if (
            entry &&
            typeof sourceSessionId === 'string' &&
            this.ctx.listed?.(sourceSessionId) &&
            this.ctx.sessionDirectory?.has(sourceSessionId)
          ) {
            entry.sourceSessionId = sourceSessionId
          }
          const response: WireMemoryGetResult = {
            action: 'get',
            revision: this.nextRevision(),
            scope: req.scope,
            entry,
          }
          return response
        }

        case 'save': {
          if (req.id !== null) {
            await this.verifyMutableEntry(req.scope, req.id, req.expectedUpdatedAt)
          }
          const raw = await this.ctx.port.request('memory.save', {
            scope: req.scope,
            id: req.id,
            draft: {
              title: req.title,
              description: req.description,
              body: req.body,
            },
          })
          const entry = projectEntry(raw)
          if (!entry) throw new PreviewError('request_failed')
          const response: WireMemorySaveResult = {
            action: 'save',
            revision: this.nextRevision(),
            scope: req.scope,
            created: req.id === null,
            entry,
          }
          return response
        }

        case 'remove': {
          await this.verifyMutableEntry(req.scope, req.id, req.expectedUpdatedAt)
          await this.ctx.port.request('memory.remove', {
            scope: req.scope,
            id: req.id,
          })
          const response: WireMemoryRemoveResult = {
            action: 'remove',
            revision: this.nextRevision(),
            scope: req.scope,
            id: req.id,
          }
          return response
        }

        case 'moveToGlobal': {
          const fromScope: WireMemoryScope = { layer: 'project', project: req.project }
          await this.verifyMutableEntry(fromScope, req.id, req.expectedUpdatedAt)
          const raw = await this.ctx.port.request('memory.moveToGlobal', {
            project: req.project,
            id: req.id,
          })
          const entry = projectEntry(raw)
          if (!entry) throw new PreviewError('request_failed')
          const response: WireMemoryMoveToGlobalResult = {
            action: 'moveToGlobal',
            revision: this.nextRevision(),
            fromProject: req.project,
            fromId: req.id,
            entry,
          }
          return response
        }

        case 'configureProvider': {
          const overview = await this.ctx.port.request('memory.overview', undefined)
          const next = changeRouting(overview, req.change)
          if (this.closing) throw new PreviewError('request_failed')
          const providers = await this.ctx.port.request('memory.setProviders', next)
          return {
            action: req.action,
            revision: this.nextRevision(),
            providers: projectProviders({ ...overview, providers }).providers,
          }
        }

        case 'scanImport':
        case 'applyImport': {
          const generation =
            req.action === 'scanImport' ? ++this.scanGeneration : this.scanGeneration
          if (req.action === 'applyImport' && this.scan?.id !== req.scan)
            throw new PreviewError('conflict')
          const overview = await this.ctx.port.request('memory.overview', undefined)
          const scan = await this.ctx.port.request('memory.importScan', undefined)
          const selection = importSelection(
            scan,
            (path) => this.authorizeProject(path),
            projectProviders(overview).providers,
          )
          if (this.closing || generation !== this.scanGeneration) throw new PreviewError('conflict')
          if (req.action === 'scanImport') {
            const id = this.nextRevision()
            this.scan = { id, fingerprint: selection.fingerprint }
            return { action: req.action, revision: id, scan: id, groups: selection.groups }
          }
          if (this.scan?.id !== req.scan || this.scan.fingerprint !== selection.fingerprint) {
            throw new PreviewError('conflict')
          }
          const params = authorizeImport(overview, selection, req.global)
          this.scan = undefined
          const result = await this.ctx.port.request('memory.import', params)
          const { imported, skipped, global } = result
          if (![imported, skipped, global].every(isNonNegativeInt))
            throw new PreviewError('request_failed')
          return { action: req.action, revision: this.nextRevision(), imported, skipped, global }
        }

        case 'setBotEnabled': {
          const overview = await this.ctx.port.request('memory.overview', undefined)
          if (typeof overview.botEnabled !== 'boolean') throw new PreviewError('unsupported_op')
          if (this.closing) throw new PreviewError('request_failed')
          await this.ctx.port.request('memory.setBotEnabled', { enabled: req.enabled })
          return { action: req.action, revision: this.nextRevision(), enabled: req.enabled }
        }

        case 'setEnabled': {
          await this.ctx.port.request('memory.setEnabled', { enabled: req.enabled })
          const response: WireMemorySetEnabledResult = {
            action: 'setEnabled',
            revision: this.nextRevision(),
            enabled: req.enabled,
          }
          return response
        }

        case 'undo': {
          const results: Array<{ undo: string; status: WireMemoryUndoStatus }> = []
          for (const undo of req.undos) {
            const status = await this.ctx.port.request('memory.undo', { undo })
            if (status !== 'undone' && status !== 'changed' && status !== 'gone') {
              throw new PreviewError('request_failed')
            }
            results.push({ undo, status })
          }
          const summary = results.find((entry) => entry.status !== 'undone')?.status ?? 'undone'
          const response: WireMemoryUndoResult = {
            action: 'undo',
            revision: this.nextRevision(),
            status: summary,
            ...(req.single ? { undo: req.undos[0] } : {}),
            results,
          }
          return response
        }

        case 'backendStatus': {
          const raw = await this.ctx.port.request('memory.backendStatus', {
            backendId: req.backendId,
          })
          return projectBackendStatus(req.backendId, raw, this.nextRevision())
        }
      }
    } catch (error) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'memory.changed') {
      const payload: WireMemoryChangedEvent = {
        event: 'changed',
        revision: this.nextRevision(),
      }
      this.ctx.emit(0, payload)
      return
    }
    if (event.type === 'memory.forgotten') {
      if (typeof event.undo !== 'string' || !UNDO_ID.test(event.undo)) return
      const plugin =
        sanitizeLine(
          typeof event.plugin === 'string' ? redactLogText(event.plugin) : '',
          MAX_BACKEND_NAME_CHARS,
        ) ?? 'Plugin'
      const title =
        sanitizeLine(
          typeof event.title === 'string' ? redactLogText(event.title) : '',
          MAX_READ_TITLE_CHARS,
        ) ?? ''
      const payload: WireMemoryForgottenEvent = {
        event: 'forgotten',
        revision: this.nextRevision(),
        plugin,
        title,
        undo: event.undo,
      }
      this.ctx.emit(0, payload)
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.scan = undefined
  }
}
