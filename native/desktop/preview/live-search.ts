import type { ConversationHit, HostEvent } from '@shared/agent-host'
import { redactLogText } from '@shared/log/process-log'
import { PortRequestError } from '@shared/port-rpc'
import { longEnough, queryWords } from '@shared/search-fold'
import {
  LEGACY_OFFICIAL,
  usableWorkflow,
  WORKFLOW_SOURCES,
  workflowText,
  type TaskStatus,
  type WireWorkflowEntry,
  type Workflow,
  type WorkflowProblem,
} from '@shared/workflow'
import type { ServiceContext } from './live-services'
import type { SessionsService } from './live-sessions'
import {
  handleSessionSearch,
  parseSessionSearchRequest,
  type SessionSearchRequest,
} from './live-search-session'
import {
  messageAnchor,
  parseEntryId,
  parseU32,
  PreviewError,
  toSafeErrorCode,
  type SafeErrorCode,
} from './protocol'

// sessions.search validates UTF-16 units and returns at most 100 candidate sessions.
const QUERY_UNITS = 200
const HOST_HITS = 100
const MAX_HITS = 50
const SNIPPET_UNITS = 200
const MAX_RESOURCE_ITEMS = 200
const MAX_ID_CHARS = 64
const MAX_TITLE_UNITS = 160
const MAX_DESC_UNITS = 240
const MAX_META_UNITS = 120
const MAX_WORKFLOW_STEPS = 64

const WORKFLOW_ID_RE = /^[a-z0-9][a-z0-9-]{0,63}$/
const TASK_STATUSES = new Set<TaskStatus>(['running', 'done', 'dropped', 'cancelled'])
const SEARCH_HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  unknown_method: 'unsupported_op',
  not_found: 'not_found',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  busy: 'session_busy',
  invalid_params: 'invalid_request',
  auth_required: 'auth_required',
  agent_unavailable: 'agent_unavailable',
  conflict: 'conflict',
}

function isPreviewErrorLike(error: unknown): error is { code: SafeErrorCode } {
  if (error instanceof PreviewError) return true
  return (
    error instanceof Error &&
    error.name === 'PreviewError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapSearchErrorCode(error: unknown): SafeErrorCode {
  if (isPreviewErrorLike(error)) return error.code
  if (isPortRequestErrorLike(error) && Object.hasOwn(SEARCH_HOST_ERROR_CODES, error.code)) {
    return SEARCH_HOST_ERROR_CODES[error.code]!
  }
  return toSafeErrorCode(error, 'request_failed')
}
const VALID_WORKFLOW_SOURCES: ReadonlySet<string> = new Set<string>([
  ...WORKFLOW_SOURCES,
  LEGACY_OFFICIAL,
])
const VALID_WORKFLOW_APPROVALS: ReadonlySet<string> = new Set<string>([
  'approved',
  'pending',
  'changed',
  LEGACY_OFFICIAL,
])

type ResourceKind = 'tasks' | 'workflows'
type ParsedRequest =
  | { action: 'search'; query: string; includeArchived: boolean }
  | { action: 'resources'; kinds: ResourceKind[] }
  | SessionSearchRequest

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  if (data.action === 'search') {
    if (
      Object.keys(data).some(
        (key) => key !== 'action' && key !== 'query' && key !== 'includeArchived',
      )
    )
      throw new PreviewError('unexpected_field')
    if (data.includeArchived !== undefined && typeof data.includeArchived !== 'boolean')
      throw new PreviewError('invalid_request')
    if (typeof data.query !== 'string') throw new PreviewError('invalid_request')
    if (data.query.length > QUERY_UNITS) throw new PreviewError('text_too_long')
    if (/[\p{Cc}\ud800-\udfff]/u.test(data.query)) throw new PreviewError('invalid_request')
    const query = data.query.trim()
    if (!longEnough(queryWords(query))) throw new PreviewError('invalid_request')
    return { action: 'search', query, includeArchived: data.includeArchived === true }
  }
  if (data.action === 'resources') {
    if (Object.keys(data).some((key) => key !== 'action' && key !== 'kinds'))
      throw new PreviewError('unexpected_field')
    if (!Array.isArray(data.kinds) || data.kinds.length === 0 || data.kinds.length > 2)
      throw new PreviewError('invalid_request')
    const kinds: ResourceKind[] = []
    for (const raw of data.kinds) {
      if (raw !== 'tasks' && raw !== 'workflows') throw new PreviewError('invalid_request')
      if (kinds.includes(raw)) throw new PreviewError('invalid_request')
      kinds.push(raw)
    }
    return { action: 'resources', kinds }
  }
  const sessionReq = parseSessionSearchRequest(data)
  if (sessionReq) return sessionReq
  throw new PreviewError('unsupported_op')
}

function safeLine(value: unknown, maxUnits: number): string {
  if (typeof value !== 'string') return ''
  const text = redactLogText(value)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/[\s\p{Cc}\u202a-\u202e\u2066-\u2069]+/gu, ' ')
    .trim()
  if (!text) return ''
  return text.length <= maxUnits
    ? text
    : text.slice(0, maxUnits - 1).replace(/[\ud800-\udbff]$/, '') + '…'
}

function safeId(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const id = value.trim()
  if (
    !id ||
    id.length > MAX_ID_CHARS ||
    /[\s\p{Cc}\ud800-\udfff\u202a-\u202e\u2066-\u2069]/u.test(id) ||
    redactLogText(id) !== id
  ) {
    return null
  }
  return id
}

function safeTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function folderBasename(rawPath: unknown): string | null {
  if (typeof rawPath !== 'string') return null
  const parts = rawPath.split(/[\\/]+/).filter(Boolean)
  const leaf = parts.at(-1)
  if (!leaf) return null
  const clean = safeLine(leaf, MAX_META_UNITS)
  return clean || null
}

function isFakeAgentId(value: unknown): boolean {
  return typeof value === 'string' && (value === 'fake' || value.startsWith('fake~'))
}

type Hit = Pick<ConversationHit, 'sessionId' | 'snippet' | 'matches'> & { anchor: string }

interface SearchTaskItem {
  id: string
  title: string
  workflowName: string
  projectName: string | null
  branch: string | null
  status: TaskStatus
  running: boolean
  needsYou: boolean
  error: boolean
  pinned: boolean
  updatedAt: number
}

interface SearchWorkflowItem {
  id: string
  name: string
  description: string | null
  stepCount: number
  approval: 'approved' | 'pending' | 'changed' | 'official'
  enabled: boolean
  usable: boolean
  addedAt: number
}

interface ResourceBucket<T> {
  items: T[]
  truncated: boolean
  error: SafeErrorCode | null
}

function projectTask(raw: unknown): SearchTaskItem | null {
  if (!isRecord(raw)) return null
  if (raw.archivedAt !== null && raw.archivedAt !== undefined) return null
  const rawAgents = Array.isArray(raw.agents) ? raw.agents : []
  if (rawAgents.length > 0 && rawAgents.every(isFakeAgentId)) return null
  const id = safeId(raw.id)
  const workflowName = safeLine(raw.workflowName, MAX_META_UNITS)
  const title = safeLine(raw.title, MAX_TITLE_UNITS) || workflowName
  const status =
    typeof raw.status === 'string' && TASK_STATUSES.has(raw.status as TaskStatus)
      ? (raw.status as TaskStatus)
      : null
  const updatedAt = safeTimestamp(raw.updatedAt)
  if (!id || !workflowName || !title || !status || updatedAt === null) return null
  const branch = safeLine(raw.branch, MAX_META_UNITS) || null
  return {
    id,
    title,
    workflowName,
    projectName: folderBasename(raw.projectPath),
    branch,
    status,
    running: raw.running === true,
    needsYou: raw.needsYou === true,
    error: raw.error === true,
    pinned: raw.pinnedAt !== null && raw.pinnedAt !== undefined,
    updatedAt,
  }
}

function projectWorkflow(raw: unknown, locale: string): SearchWorkflowItem | null {
  if (!isRecord(raw)) return null
  const entry = raw as Partial<WireWorkflowEntry>
  if (typeof entry.id !== 'string' || !WORKFLOW_ID_RE.test(entry.id)) return null
  if (typeof entry.source !== 'string' || !VALID_WORKFLOW_SOURCES.has(entry.source)) return null
  if (typeof entry.approval !== 'string' || !VALID_WORKFLOW_APPROVALS.has(entry.approval))
    return null
  const rawWorkflow = isRecord(entry.workflow) ? entry.workflow : null
  const rawProblems = Array.isArray(entry.problems) ? entry.problems : []
  const enabled = entry.enabled !== false
  const approval = entry.approval as SearchWorkflowItem['approval']
  const usable = usableWorkflow({
    workflow: rawWorkflow as WireWorkflowEntry['workflow'],
    problems: rawProblems as WorkflowProblem[],
    approval,
    enabled,
  })
  const localized =
    rawWorkflow && typeof rawWorkflow.name === 'string' && isRecord(rawWorkflow.locales)
      ? workflowText(
          {
            name: rawWorkflow.name,
            description: typeof rawWorkflow.description === 'string' ? rawWorkflow.description : '',
            locales: rawWorkflow.locales as Workflow['locales'],
          },
          locale,
        )
      : null
  const name =
    safeLine(localized?.name ?? rawWorkflow?.name, MAX_TITLE_UNITS) ||
    safeLine(entry.name, MAX_TITLE_UNITS) ||
    entry.id
  const description =
    safeLine(localized?.description ?? rawWorkflow?.description, MAX_DESC_UNITS) || null
  const stepCount =
    rawWorkflow && Array.isArray(rawWorkflow.steps)
      ? Math.min(rawWorkflow.steps.length, MAX_WORKFLOW_STEPS)
      : 0
  const addedAt = safeTimestamp(entry.addedAt) ?? 0
  return {
    id: entry.id,
    name,
    description,
    stepCount,
    approval,
    enabled,
    usable,
    addedAt,
  }
}

function projectHit(hit: ConversationHit, sessionId: string): Hit {
  const { role, matches, entryId } = hit
  if (
    !parseEntryId(entryId) ||
    (role !== 'user' && role !== 'agent') ||
    typeof hit.snippet !== 'string' ||
    (matches !== undefined && !parseU32(matches))
  )
    throw new PreviewError('request_failed')

  // Mask before clipping. Keep the wire text single-line and valid for Rust's JSON decoder.
  const text = redactLogText(hit.snippet)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/[\s\p{Cc}\u202a-\u202e\u2066-\u2069]+/gu, ' ')
    .trim()
  if (!text) throw new PreviewError('request_failed')
  const snippet =
    text.length <= SNIPPET_UNITS
      ? text
      : text.slice(0, SNIPPET_UNITS - 1).replace(/[\ud800-\udbff]$/, '') + '…'
  return {
    sessionId,
    anchor: messageAnchor(sessionId, entryId),
    snippet,
    ...(matches === undefined ? {} : { matches }),
  }
}

export class SearchService {
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly searchArchives?: SessionsService['searchArchives'],
  ) {}

  private async fetchTasks(): Promise<ResourceBucket<SearchTaskItem>> {
    try {
      const rawList = await this.ctx.port.request('tasks.list', undefined)
      if (!Array.isArray(rawList)) {
        return { items: [], truncated: false, error: 'request_failed' }
      }
      const items: SearchTaskItem[] = []
      const seen = new Set<string>()
      let truncated = false
      for (const raw of rawList) {
        const projected = projectTask(raw)
        if (!projected || seen.has(projected.id)) continue
        if (items.length === MAX_RESOURCE_ITEMS) {
          truncated = true
          break
        }
        items.push(projected)
        seen.add(projected.id)
      }
      return { items, truncated, error: null }
    } catch (error) {
      return { items: [], truncated: false, error: mapSearchErrorCode(error) }
    }
  }

  private async fetchWorkflows(): Promise<ResourceBucket<SearchWorkflowItem>> {
    try {
      const rawList = await this.ctx.port.request('workflows.list', undefined)
      if (!Array.isArray(rawList)) {
        return { items: [], truncated: false, error: 'request_failed' }
      }
      const items: SearchWorkflowItem[] = []
      const seen = new Set<string>()
      let truncated = false
      const locale = this.ctx.locale?.() ?? 'en'
      for (const raw of rawList) {
        const projected = projectWorkflow(raw, locale)
        if (!projected || seen.has(projected.id)) continue
        if (items.length === MAX_RESOURCE_ITEMS) {
          truncated = true
          break
        }
        items.push(projected)
        seen.add(projected.id)
      }
      return { items, truncated, error: null }
    } catch (error) {
      return { items: [], truncated: false, error: mapSearchErrorCode(error) }
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = parseRequest(data)
    if (req.action === 'sessionFind' || req.action === 'sessionOutline') {
      return handleSessionSearch(this.ctx, id, token, req, () => this.closing)
    }
    if (req.action === 'resources') {
      const wantTasks = req.kinds.includes('tasks')
      const wantWorkflows = req.kinds.includes('workflows')
      const [tasks, workflows] = await Promise.all([
        wantTasks ? this.fetchTasks() : Promise.resolve(undefined),
        wantWorkflows ? this.fetchWorkflows() : Promise.resolve(undefined),
      ])
      return {
        action: 'resources',
        ...(tasks ? { tasks } : {}),
        ...(workflows ? { workflows } : {}),
      }
    }
    try {
      if (req.includeArchived && !this.searchArchives)
        throw new PreviewError('operation_restricted')
      const archived = req.includeArchived ? await this.searchArchives!(req.query) : undefined
      const result =
        archived?.result ?? (await this.ctx.port.request('sessions.search', { query: req.query }))
      if (this.closing) throw new PreviewError('session_closed')
      if (!Array.isArray(result.hits)) throw new PreviewError('request_failed')
      const hits: Hit[] = []
      const seen = new Set<string>()
      let limited = false
      for (const hit of result.hits.slice(0, HOST_HITS)) {
        // Visibility can change while the index is being read. Never use the active
        // replica binding here: unopened catalog entries have no binding yet.
        const key = parseEntryId(hit?.sessionId)
        if (
          !key ||
          /[\ud800-\udfff]/u.test(key) ||
          hit.archived ||
          hit.summary?.archivedAt != null ||
          seen.has(key) ||
          !this.ctx.listed(key) ||
          redactLogText(key) !== key
        )
          continue
        if (hits.length === MAX_HITS) {
          limited = true
          break
        }
        hits.push(projectHit(hit, key))
        seen.add(key)
      }
      // Index progress counts include sessions outside this window's catalog.
      return {
        hits,
        indexing: result.indexing != null,
        limited,
        ...(archived ? { archives: archived.archives } : {}),
      }
    } catch (error) {
      throw new PreviewError(mapSearchErrorCode(error))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'task.changed' || event.type === 'task.removed') {
      this.ctx.emit?.(0, { event: 'resourcesDirty', kind: 'tasks' })
    } else if (event.type === 'workflows.changed') {
      this.ctx.emit?.(0, { event: 'resourcesDirty', kind: 'workflows' })
    }
  }

  async close(): Promise<void> {
    this.closing = true
  }
}
