// Multi-host workspace aggregation index for GPUI main window.
// Fetches real read-only lists and search hits over already-connected RemoteHub ports
// (never starts RemoteHub, reconnects, or invokes mutating host actions), caches per
// (hostId, generation, kind), serves 60-item pages with real origin-host IDs, and
// invalidates cleanly on HostEvent / resync / disconnect / generation changes.
import { clearTimeout, setTimeout } from 'node:timers'
import type {
  ConversationHit,
  HostEvent,
  HostMethod,
  HostParams,
  HostResult,
  Project,
  RoutineList,
  SessionSummary,
} from '@shared/agent-host'
import { showsFailure } from '@shared/agent-host'
import type { ArtifactSummary } from '@shared/artifacts'
import { botWorkVisibility, type BotList, type BotView } from '@shared/bots'
import {
  botHandleTag,
  buildBotSearchHaystack,
  buildTaskSearchHaystack,
  filterSearchEntries,
  haystackOf,
  isSessionSearchable,
  normalizeSearchSnippet,
  sortSearchEntries,
  type GlobalSearchKind,
  type SearchableEntry,
} from '@shared/global-search'
import { redactLogText } from '@shared/log/process-log'
import { markdownFirstLine } from '@shared/markdown-line'
import { PLUGIN_SEARCH_LIMITS, type PluginSlotSearchResult } from '@shared/plugin-slot-content'
import { PLUGIN_SLOT_ENTRY_ID } from '@shared/plugin-slots'
import { PLUGIN_VIEW_ID, type PluginViewErrorCode } from '@shared/plugin-views'
import { pluginState, type InstalledKettuPlugin } from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import { forbiddenToDevices } from '@shared/remote/allow-list'
import type { RoutineView } from '@shared/routines'
import { foldText, longEnough, queryWords } from '@shared/search-fold'
import type { TaskSummary, WireWorkflowEntry, WorkflowLocale } from '@shared/workflow'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export const WORKSPACE_PAGE_SIZE = 60
const DEFAULT_REQUEST_TIMEOUT_MS = 15_000
const MAX_QUERY_UNITS = 200
const MAX_CURSOR_CHARS = 256
const MAX_HOST_ID_CHARS = 128
const MAX_ITEM_ID_CHARS = 1024
const MAX_TEXT_CHARS = 2_000
const MAX_INDEX_ITEMS = 5_000
const MAX_ARCHIVED_SESSIONS = 100
const MAX_PLUGIN_SLOTS_PER_PLUGIN = 32
const MAX_PLUGIN_SEARCH_ROWS = 20
const MAX_PLUGIN_ROW_ID_CHARS = 160
const MAX_PLUGIN_TITLE_CHARS = 200
const MAX_PLUGIN_SUBTITLE_CHARS = 300
const MAX_PLUGIN_URL_CHARS = 2_000
const MAX_PLUGIN_PARAM_KEYS = 32

const REMOTE_HOST_ONLY_METHODS: ReadonlySet<string> = new Set<HostMethod>([
  'media.authorize',
  'artifacts.content',
  'artifacts.runtime',
])

export type WorkspaceResourceKind =
  'sessions' | 'tasks' | 'routines' | 'artifacts' | 'bots' | 'plugins' | 'projects' | 'workflows'

export type WorkspaceItemTarget = WorkspaceResourceKind | 'plugin_result'

export type WorkspacePageKind = WorkspaceResourceKind | 'conversations' | 'search'

export interface WorkspacePageItem {
  id: string
  title: string
  description?: string
  project?: string
  status?: string
  unread?: boolean
  archived?: boolean
  updatedAt?: number
  target?: WorkspaceItemTarget
  pluginId?: string
  entryId?: string
  rowId?: string
  view?: string
  params?: Record<string, string>
  url?: string
  openHome?: boolean
}

export interface WorkspacePageResponse {
  action: 'workspacePage'
  hostId: string
  kind: WorkspacePageKind
  items: WorkspacePageItem[]
  next?: string
  total?: number
}

export interface WorkspaceChangedEvent {
  event: 'workspaceChanged'
  hostId: string
  kind?: WorkspacePageKind
}

export interface WorkspaceIndexOptions {
  getPort: (hostId: string) => { generation: number; port: HostRequester }
  currentGeneration: (hostId: string) => number | null
  locale: () => string
  onChanged: (hostId: string, kind?: WorkspacePageKind) => void
  pageSize?: number
  requestTimeoutMs?: number
}

interface ParsedWorkspacePageRequest {
  hostId: string
  kind: WorkspacePageKind
  query: string
  cursor: { generation: number; offset: number } | null
  includeArchived: boolean
}

interface RemotePluginSearchSource {
  pluginId: string
  pluginTitle: string
  entryId: string
  entryTitle: string
}

interface IndexedEntry extends SearchableEntry {
  item: WorkspacePageItem
}

interface HostCache {
  generation: number
  kinds: Map<WorkspaceResourceKind, IndexedEntry[]>
  inFlight: Map<WorkspaceResourceKind, Promise<IndexedEntry[]>>
  searchSources?: RemotePluginSearchSource[]
}

const WORKSPACE_PAGE_KEYS = new Set([
  'action',
  'hostId',
  'kind',
  'query',
  'cursor',
  'includeArchived',
])

const RESOURCE_KINDS: readonly WorkspaceResourceKind[] = [
  'sessions',
  'tasks',
  'routines',
  'artifacts',
  'bots',
  'plugins',
  'projects',
  'workflows',
]

const WORKSPACE_KINDS: ReadonlySet<string> = new Set<WorkspacePageKind>([
  ...RESOURCE_KINDS,
  'conversations',
  'search',
])

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  unknown_method: 'unsupported_op',
  unsupported: 'unsupported_op',
  not_found: 'not_found',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  busy: 'session_busy',
  invalid_params: 'invalid_request',
  auth_required: 'auth_required',
  agent_unavailable: 'agent_unavailable',
  host_offline: 'agent_unavailable',
  unavailable: 'agent_unavailable',
  host_restarted: 'session_closed',
  window_revoked: 'session_closed',
  conflict: 'conflict',
  timeout: 'request_failed',
}

const TARGET_SEARCH_KIND: Readonly<Record<WorkspaceItemTarget, GlobalSearchKind>> = {
  sessions: 'session',
  tasks: 'task',
  routines: 'routine',
  artifacts: 'artifact',
  bots: 'bot',
  plugins: 'pluginAction',
  projects: 'project',
  workflows: 'workflow',
  plugin_result: 'pluginAction',
}

const TARGET_ORDER: Readonly<Record<WorkspaceItemTarget, number>> = {
  sessions: 0,
  bots: 1,
  tasks: 2,
  workflows: 3,
  artifacts: 4,
  routines: 5,
  projects: 6,
  plugins: 7,
  plugin_result: 8,
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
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

export function mapWorkspaceErrorCode(error: unknown): SafeErrorCode {
  if (isPreviewErrorLike(error)) return error.code
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return HOST_ERROR_CODES[error.code]!
  }
  return toSafeErrorCode(error, 'request_failed')
}

function isHostUnavailableError(code: SafeErrorCode): boolean {
  return code === 'agent_unavailable' || code === 'session_closed' || code === 'conflict'
}

function parseHostId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_HOST_ID_CHARS ||
    value.trim() !== value ||
    /\s/.test(value) ||
    hasControlOrSurrogate(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  const lowered = value.toLowerCase()
  if (value === '*' || value.includes('*') || lowered === 'all') {
    throw new PreviewError('invalid_request')
  }
  if (!/^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseCursor(raw: unknown): { generation: number; offset: number } | null {
  if (raw === undefined) return null
  if (
    typeof raw !== 'string' ||
    raw.length === 0 ||
    raw.length > MAX_CURSOR_CHARS ||
    hasControlOrSurrogate(raw)
  ) {
    throw new PreviewError('invalid_request')
  }
  const match = /^g([1-9]\d*):(\d+)$/.exec(raw)
  if (!match) throw new PreviewError('invalid_request')
  const generation = Number(match[1])
  const offset = Number(match[2])
  if (
    !Number.isSafeInteger(generation) ||
    generation < 1 ||
    !Number.isSafeInteger(offset) ||
    offset < 0 ||
    offset > MAX_INDEX_ITEMS * 8
  ) {
    throw new PreviewError('invalid_request')
  }
  return { generation, offset }
}

function formatCursor(generation: number, offset: number): string {
  return `g${generation}:${offset}`
}

function parseWorkspacePageRequest(data: Record<string, unknown>): ParsedWorkspacePageRequest {
  for (const key of Object.keys(data)) {
    if (!WORKSPACE_PAGE_KEYS.has(key)) throw new PreviewError('unexpected_field')
  }
  const hostId = parseHostId(data.hostId)
  if (typeof data.kind !== 'string' || !WORKSPACE_KINDS.has(data.kind)) {
    throw new PreviewError('invalid_request')
  }
  let query = ''
  if (data.query !== undefined) {
    if (typeof data.query !== 'string') throw new PreviewError('invalid_request')
    if (data.query.length > MAX_QUERY_UNITS) throw new PreviewError('text_too_long')
    if (hasControlOrSurrogate(data.query)) throw new PreviewError('invalid_request')
    query = data.query.trim()
  }
  if (data.includeArchived !== undefined && typeof data.includeArchived !== 'boolean') {
    throw new PreviewError('invalid_request')
  }
  const cursor = parseCursor(data.cursor)
  return {
    hostId,
    kind: data.kind as WorkspacePageKind,
    query,
    cursor,
    includeArchived: data.includeArchived === true,
  }
}

/** Preserves real origin-host IDs verbatim while rejecting empty or malformed strings. */
function cleanHostItemId(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  if (
    raw.length === 0 ||
    raw.length > MAX_ITEM_ID_CHARS ||
    raw.trim() !== raw ||
    /[\p{Cc}\ud800-\udfff\u202a-\u202e\u2066-\u2069]/u.test(raw)
  ) {
    return null
  }
  return raw
}

/**
 * Cleans display text without harsh truncation: strips control/BiDi characters, collapses
 * whitespace, redacts secrets, and applies only a high defensive ceiling.
 */
function cleanDisplayText(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  const cleaned = redactLogText(raw)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/[\s\p{Cc}\u202a-\u202e\u2066-\u2069]+/gu, ' ')
    .trim()
  if (!cleaned) return undefined
  return cleaned.length <= MAX_TEXT_CHARS ? cleaned : cleaned.slice(0, MAX_TEXT_CHARS)
}

function cleanTimestamp(raw: unknown): number | undefined {
  return typeof raw === 'number' && Number.isSafeInteger(raw) && raw > 0 ? raw : undefined
}

function folderBasename(rawPath: unknown): string | undefined {
  if (typeof rawPath !== 'string' || !rawPath.trim()) return undefined
  const parts = rawPath.split(/[\\/]+/).filter(Boolean)
  const leaf = parts.at(-1)
  return leaf ? cleanDisplayText(leaf) : undefined
}

function folderParentDir(rawPath: unknown): string | undefined {
  if (typeof rawPath !== 'string') return undefined
  const trimmed = rawPath.trim().replace(/[\\/]+$/, '')
  if (!trimmed) return undefined
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  if (sep < 0) return undefined
  if (sep === 0) return '/'
  if (sep === 2 && trimmed[1] === ':') return trimmed.slice(0, 3)
  return cleanDisplayText(trimmed.slice(0, sep))
}

function pickWorkflowLocale(
  locales: Record<string, WorkflowLocale> | undefined,
  locale: string,
): WorkflowLocale | undefined {
  if (!isRecord(locales)) return undefined
  const exact = locales[locale]
  if (isRecord(exact)) return exact as WorkflowLocale
  const base = locale.split('-')[0]?.toLowerCase()
  if (base) {
    for (const [key, value] of Object.entries(locales)) {
      if (
        (key.toLowerCase() === base || key.toLowerCase().startsWith(`${base}-`)) &&
        isRecord(value)
      ) {
        return value as WorkflowLocale
      }
    }
  }
  return undefined
}

function isFakeAgentId(value: unknown): boolean {
  return typeof value === 'string' && (value === 'fake' || value.startsWith('fake~'))
}

function pickLocalizedText(
  map: Record<string, string> | undefined,
  locale: string,
): string | undefined {
  if (!isRecord(map)) return undefined
  const exact = map[locale]
  if (typeof exact === 'string' && exact.trim()) return cleanDisplayText(exact)
  const base = locale.split('-')[0]
  if (base) {
    for (const [key, value] of Object.entries(map)) {
      if (
        (key === base || key.toLowerCase().startsWith(`${base.toLowerCase()}-`)) &&
        typeof value === 'string' &&
        value.trim()
      ) {
        return cleanDisplayText(value)
      }
    }
  }
  return undefined
}

function projectSessionEntry(raw: unknown, allowArchived = false): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const summary = raw as unknown as SessionSummary
  if (isFakeAgentId(summary.agentId)) return null
  if (
    !isSessionSearchable({
      origin: summary.origin,
      bot: summary.bot,
      botWorkVisible:
        summary.origin === 'bot_work'
          ? botWorkVisibility({ origin: 'bot_work', bot: summary.bot }, null) === 'project'
          : undefined,
      prepared: summary.prepared,
      missing: summary.missing,
      empty: summary.empty,
      archived: summary.archivedAt !== null && summary.archivedAt !== undefined,
      includeArchived: allowArchived,
    })
  ) {
    return null
  }
  const id = cleanHostItemId(summary.id)
  if (!id) return null
  const project = summary.scratch
    ? undefined
    : folderBasename(summary.projectOwner ?? summary.projectPath)
  const rawDesc = cleanDisplayText(summary.description)
  const branch = cleanDisplayText(summary.branch)
  const title = cleanDisplayText(summary.title) ?? rawDesc ?? project ?? id
  const description =
    rawDesc && rawDesc !== title ? rawDesc : branch && branch !== title ? branch : undefined
  const pendingPerms =
    (typeof summary.permissionCount === 'number' && summary.permissionCount > 0) ||
    (typeof summary.directPermissionCount === 'number' && summary.directPermissionCount > 0)
  const failed = showsFailure({
    status: summary.status,
    attention: summary.attention,
    manualUnread: summary.manualUnread,
  })
  const archived = summary.archivedAt !== null && summary.archivedAt !== undefined
  const status = failed
    ? 'error'
    : pendingPerms || summary.status === 'awaiting_permission'
      ? 'awaiting_permission'
      : archived
        ? 'archived'
        : cleanDisplayText(summary.status)
  const unread =
    !archived &&
    (summary.attention === 'unread' || summary.manualUnread === true || pendingPerms || failed)
  const updatedAt = cleanTimestamp(summary.updatedAt) ?? cleanTimestamp(summary.createdAt)
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(project ? { project } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(archived ? { archived: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'sessions',
  }
  return {
    kind: TARGET_SEARCH_KIND.sessions,
    title,
    primary: foldText(title),
    exactTerms: [foldText(title)],
    haystack: haystackOf(title, description, project, branch, summary.agentId),
    at: updatedAt ?? 0,
    item,
  }
}

function projectTaskEntry(raw: unknown): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const task = raw as unknown as TaskSummary
  if (task.archivedAt !== null && task.archivedAt !== undefined) return null
  const agents = Array.isArray(task.agents) ? task.agents : []
  if (agents.length > 0 && agents.every(isFakeAgentId)) return null
  const id = cleanHostItemId(task.id)
  if (!id) return null
  const workflowName = cleanDisplayText(task.workflowName)
  const title = cleanDisplayText(task.title) ?? workflowName ?? id
  const branch = cleanDisplayText(task.branch)
  const descParts = [
    workflowName && workflowName !== title ? workflowName : undefined,
    branch,
  ].filter(Boolean)
  const description = descParts.length > 0 ? descParts.join(' · ') : undefined
  const project = folderBasename(task.projectPath)
  const status = task.error
    ? 'error'
    : task.needsYou
      ? 'needs_you'
      : task.running
        ? 'running'
        : cleanDisplayText(task.status)
  const unread =
    task.unread === true ||
    task.manualUnread === true ||
    task.needsYou === true ||
    task.error === true
  const updatedAt = cleanTimestamp(task.updatedAt) ?? cleanTimestamp(task.createdAt)
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(project ? { project } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'tasks',
  }
  return {
    kind: TARGET_SEARCH_KIND.tasks,
    title,
    primary: foldText(title),
    exactTerms: [foldText(title)],
    haystack: buildTaskSearchHaystack({
      title,
      workflowName: workflowName ?? '',
      project: project ?? null,
      branch: branch ?? null,
    }),
    at: updatedAt ?? 0,
    item,
  }
}

function projectRoutineEntry(raw: unknown): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const routine = raw as unknown as RoutineView
  const id = cleanHostItemId(routine.id)
  if (!id) return null
  const promptLine =
    typeof routine.prompt === 'string'
      ? cleanDisplayText(markdownFirstLine(routine.prompt))
      : undefined
  const title = cleanDisplayText(routine.name) ?? promptLine ?? id
  const lastSummary = cleanDisplayText(routine.lastRun?.output)
  const description =
    lastSummary && lastSummary !== title
      ? lastSummary
      : promptLine && promptLine !== title
        ? promptLine
        : undefined
  const project = folderBasename(routine.projectPath)
  const status = routine.activeRun ? 'running' : cleanDisplayText(routine.state)
  const unseenFailed =
    typeof routine.unseen?.failed === 'number' && Number.isFinite(routine.unseen.failed)
      ? routine.unseen.failed
      : 0
  const unseenEnded =
    typeof routine.unseen?.ended === 'number' && Number.isFinite(routine.unseen.ended)
      ? routine.unseen.ended
      : 0
  const unread = unseenFailed + unseenEnded > 0
  const updatedAt =
    cleanTimestamp(routine.activeRun?.startedAt) ??
    cleanTimestamp(routine.lastRun?.endedAt) ??
    cleanTimestamp(routine.lastRun?.startedAt) ??
    cleanTimestamp(routine.updatedAt) ??
    cleanTimestamp(routine.createdAt)
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(project ? { project } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'routines',
  }
  return {
    kind: TARGET_SEARCH_KIND.routines,
    title,
    primary: foldText(title),
    exactTerms: [foldText(title)],
    haystack: haystackOf(title, description, promptLine, project, status),
    at: updatedAt ?? 0,
    item,
  }
}

function projectArtifactEntry(raw: unknown): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const artifact = raw as unknown as ArtifactSummary
  if (artifact.deletedAt !== null && artifact.deletedAt !== undefined) return null
  const id = cleanHostItemId(artifact.id)
  if (!id) return null
  const title = cleanDisplayText(artifact.title) ?? id
  const kindLabel = artifact.canvas ? 'canvas' : cleanDisplayText(artifact.type)
  const fileLabel = cleanDisplayText(artifact.projectFile)
  const descParts = [kindLabel, fileLabel].filter(Boolean)
  const description = descParts.length > 0 ? descParts.join(' · ') : undefined
  const project = artifact.scratch ? undefined : folderBasename(artifact.project)
  const editing =
    (Array.isArray(artifact.editing) && artifact.editing.length > 0) || Boolean(artifact.writing)
  const status = editing ? 'editing' : kindLabel
  const unread =
    artifact.seen !== undefined &&
    (artifact.seen === null ||
      (typeof artifact.seen === 'number' &&
        typeof artifact.version === 'number' &&
        artifact.version > artifact.seen))
  const updatedAt = cleanTimestamp(artifact.updatedAt) ?? cleanTimestamp(artifact.createdAt)
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(project ? { project } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'artifacts',
  }
  return {
    kind: TARGET_SEARCH_KIND.artifacts,
    title,
    primary: foldText(title),
    exactTerms: [foldText(title)],
    haystack: haystackOf(title, description, project, kindLabel, fileLabel),
    at: updatedAt ?? 0,
    item,
  }
}

function projectBotEntry(raw: unknown): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const bot = raw as unknown as BotView
  const id = cleanHostItemId(bot.id)
  if (!id) return null
  const handleTag = botHandleTag(bot.handle)
  const rawHandle = handleTag ? handleTag.slice(1) : undefined
  const title = cleanDisplayText(bot.name) ?? handleTag ?? id
  const bio = cleanDisplayText(bot.description)
  const descParts = [handleTag && handleTag !== title ? handleTag : undefined, bio].filter(Boolean)
  const description = descParts.length > 0 ? descParts.join(' · ') : undefined
  const status = bot.paused ? 'paused' : cleanDisplayText(bot.status)
  const unread =
    bot.unread === true || (typeof bot.needsYouCount === 'number' && bot.needsYouCount > 0)
  const updatedAt =
    cleanTimestamp(bot.lastActivityAt) ??
    cleanTimestamp(bot.lastWorkAt) ??
    cleanTimestamp(bot.updatedAt) ??
    cleanTimestamp(bot.createdAt)
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'bots',
  }
  const exactTerms = [
    foldText(title),
    ...(handleTag ? [foldText(handleTag)] : []),
    ...(rawHandle ? [foldText(rawHandle)] : []),
  ].filter(Boolean)
  return {
    kind: TARGET_SEARCH_KIND.bots,
    title,
    primary: haystackOf(title, handleTag),
    exactTerms,
    haystack: buildBotSearchHaystack({
      name: title,
      handle: typeof bot.handle === 'string' ? bot.handle : '',
      description: bio ?? null,
    }),
    at: updatedAt ?? 0,
    item,
  }
}

function projectPluginEntry(raw: unknown, locale: string): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const plugin = raw as unknown as InstalledKettuPlugin
  const id = cleanHostItemId(plugin.id)
  if (!id) return null
  const contents = isRecord(plugin.contents) ? plugin.contents : null
  const title =
    (contents ? pickLocalizedText(contents.titles, locale) : undefined) ??
    (contents ? cleanDisplayText(contents.title) : undefined) ??
    (contents ? cleanDisplayText(contents.name) : undefined) ??
    id
  const description =
    (contents ? pickLocalizedText(contents.descriptions, locale) : undefined) ??
    (contents ? cleanDisplayText(contents.description) : undefined) ??
    cleanDisplayText(plugin.status) ??
    cleanDisplayText(plugin.origin)
  let status: string | undefined
  if (contents) {
    try {
      status = pluginState(plugin)
    } catch {
      status = plugin.enabled ? 'ready' : 'off'
    }
  } else {
    status = plugin.enabled ? 'ready' : 'off'
  }
  const unread =
    status === 'needsSetup' ||
    status === 'error' ||
    status === 'recalled' ||
    (plugin.held !== null && plugin.held !== undefined)
  const updatedAt = cleanTimestamp(plugin.updatedAt) ?? cleanTimestamp(plugin.installedAt)
  const tags =
    contents && Array.isArray(contents.tags)
      ? contents.tags.filter((t) => typeof t === 'string')
      : []
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'plugins',
  }
  return {
    kind: TARGET_SEARCH_KIND.plugins,
    title,
    primary: haystackOf(title, contents ? cleanDisplayText(contents.name) : undefined),
    exactTerms: [
      foldText(title),
      ...(contents && typeof contents.name === 'string' ? [foldText(contents.name)] : []),
    ].filter(Boolean),
    haystack: haystackOf(
      title,
      contents ? cleanDisplayText(contents.name) : undefined,
      description,
      cleanDisplayText(plugin.origin),
      ...tags,
    ),
    at: updatedAt ?? 0,
    item,
  }
}

function projectProjectEntry(raw: unknown): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const project = raw as unknown as Project
  if (project.missing === true) return null
  if (project.archivedAt !== null && project.archivedAt !== undefined) return null
  const id = cleanHostItemId(project.path)
  if (!id) return null
  const title = cleanDisplayText(project.name) ?? folderBasename(project.path) ?? id
  const description = folderParentDir(project.path)
  const updatedAt = cleanTimestamp(project.lastActivityAt) ?? cleanTimestamp(project.lastOpenedAt)
  const extraFolders = Array.isArray(project.folders)
    ? project.folders.filter((item): item is string => typeof item === 'string')
    : []
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'projects',
  }
  return {
    kind: TARGET_SEARCH_KIND.projects,
    title,
    primary: foldText(title),
    exactTerms: [foldText(title)],
    haystack: haystackOf(title, project.path, ...extraFolders),
    at: updatedAt ?? 0,
    item,
  }
}

function projectWorkflowEntry(raw: unknown, locale: string): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const entry = raw as unknown as WireWorkflowEntry
  const id = cleanHostItemId(entry.id)
  if (!id) return null
  const wf = isRecord(entry.workflow) ? entry.workflow : null
  const localized = wf
    ? pickWorkflowLocale(wf.locales as Record<string, WorkflowLocale> | undefined, locale)
    : undefined
  const title =
    cleanDisplayText(localized?.name) ??
    cleanDisplayText(wf?.name) ??
    cleanDisplayText(entry.name) ??
    id
  const description = cleanDisplayText(localized?.description) ?? cleanDisplayText(wf?.description)
  const pendingApproval = entry.approval !== 'approved' && entry.approval !== 'official'
  const status = pendingApproval ? 'pending' : entry.enabled === false ? 'disabled' : undefined
  const unread = pendingApproval
  const updatedAt =
    cleanTimestamp(entry.changedAt) ??
    cleanTimestamp(entry.approvedAt) ??
    cleanTimestamp(entry.addedAt)
  const tags = wf && Array.isArray(wf.tags) ? wf.tags.filter((t) => typeof t === 'string') : []
  const item: WorkspacePageItem = {
    id,
    title,
    ...(description ? { description } : {}),
    ...(status ? { status } : {}),
    ...(unread ? { unread: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'workflows',
  }
  return {
    kind: TARGET_SEARCH_KIND.workflows,
    title,
    primary: foldText(title),
    exactTerms: [foldText(title), foldText(id)],
    haystack: haystackOf(title, id, description, cleanDisplayText(entry.name), ...tags),
    at: updatedAt ?? 0,
    item,
  }
}

function sanitizePluginUrl(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > MAX_PLUGIN_URL_CHARS || hasControlOrSurrogate(trimmed)) {
    return undefined
  }
  const lower = trimmed.toLowerCase()
  return lower.startsWith('https://') || lower.startsWith('http://') ? trimmed : undefined
}

function sanitizePluginParams(raw: unknown): Record<string, string> | undefined {
  if (!isRecord(raw)) return undefined
  const out: Record<string, string> = {}
  let count = 0
  for (const [k, v] of Object.entries(raw)) {
    if (count >= MAX_PLUGIN_PARAM_KEYS) break
    if (!k || k.length > 64 || hasControlOrSurrogate(k) || typeof v !== 'string') continue
    const cleanVal = cleanDisplayText(v)
    if (cleanVal === undefined && v !== '') continue
    out[k] = cleanVal ?? ''
    count += 1
  }
  return count > 0 ? out : undefined
}

function extractPluginSearchSources(
  rawList: readonly unknown[],
  locale: string,
): RemotePluginSearchSource[] {
  const sources: RemotePluginSearchSource[] = []
  const seen = new Set<string>()
  for (const raw of rawList.slice(0, MAX_INDEX_ITEMS)) {
    if (!isRecord(raw)) continue
    const plugin = raw as unknown as InstalledKettuPlugin
    const pluginId = cleanHostItemId(plugin.id)
    if (!pluginId || !plugin.enabled) continue
    const contents = isRecord(plugin.contents) ? plugin.contents : null
    if (!contents || !Array.isArray(contents.slots) || contents.slots.length === 0) continue
    const normalizedForState: InstalledKettuPlugin = {
      ...plugin,
      contents: {
        ...plugin.contents,
        settings: Array.isArray(contents.settings) ? contents.settings : [],
      },
    }
    try {
      if (pluginState(normalizedForState) !== 'ready') continue
    } catch {
      continue
    }
    const pluginTitle =
      pickLocalizedText(contents.titles, locale) ??
      cleanDisplayText(contents.title) ??
      cleanDisplayText(contents.name) ??
      pluginId
    for (const rawDecl of contents.slots.slice(0, MAX_PLUGIN_SLOTS_PER_PLUGIN)) {
      if (!isRecord(rawDecl) || rawDecl.slot !== 'search.source') continue
      if (typeof rawDecl.id !== 'string' || !PLUGIN_SLOT_ENTRY_ID.test(rawDecl.id)) continue
      const key = `${pluginId}/${rawDecl.id}`
      if (seen.has(key)) continue
      seen.add(key)
      const entryTitle =
        pickLocalizedText(rawDecl.title as Record<string, string> | undefined, locale) ??
        cleanDisplayText(rawDecl.id) ??
        rawDecl.id
      sources.push({
        pluginId,
        pluginTitle,
        entryId: rawDecl.id,
        entryTitle,
      })
    }
  }
  return sources
}

function toPluginViewErrorCode(code: SafeErrorCode): PluginViewErrorCode {
  switch (code) {
    case 'not_found':
      return 'not_found'
    case 'startup_timeout':
      return 'timeout'
    case 'operation_restricted':
    case 'agent_unavailable':
    case 'project_unavailable':
      return 'unavailable'
    case 'invalid_request':
      return 'invalid'
    default:
      return 'request_failed'
  }
}

function projectPluginSearchRows(
  source: RemotePluginSearchSource,
  result: PluginSlotSearchResult,
  locale: string,
): IndexedEntry[] {
  const isZh = locale.toLowerCase().startsWith('zh')
  if (!result.ok) {
    const detail = cleanDisplayText(result.error?.detail) ?? cleanDisplayText(result.error?.code)
    const title = isZh ? `${source.pluginTitle} 搜索失败` : `${source.pluginTitle} search failed`
    const item: WorkspacePageItem = {
      id: `${source.pluginId}/${source.entryId}/error`,
      title,
      ...(detail ? { description: detail } : {}),
      project: source.pluginTitle,
      status: source.entryTitle,
      target: 'plugin_result',
      pluginId: source.pluginId,
      entryId: source.entryId,
      openHome: true,
    }
    return [
      {
        kind: 'pluginAction',
        title,
        haystack: '',
        at: 0,
        item,
      },
    ]
  }
  const rows = Array.isArray(result.rows) ? result.rows.slice(0, MAX_PLUGIN_SEARCH_ROWS) : []
  const out: IndexedEntry[] = []
  for (let i = 0; i < rows.length; i++) {
    const raw = rows[i]
    if (!isRecord(raw)) continue
    const rawRowId = typeof raw.id === 'string' ? cleanDisplayText(raw.id) : undefined
    const rawTitle = cleanDisplayText(raw.title)
    if (!rawRowId || rawRowId.length > MAX_PLUGIN_ROW_ID_CHARS || !rawTitle) continue
    const title =
      rawTitle.length <= MAX_PLUGIN_TITLE_CHARS
        ? rawTitle
        : rawTitle.slice(0, MAX_PLUGIN_TITLE_CHARS)
    const rawSub = cleanDisplayText(raw.subtitle)
    const description =
      rawSub && rawSub.length > MAX_PLUGIN_SUBTITLE_CHARS
        ? rawSub.slice(0, MAX_PLUGIN_SUBTITLE_CHARS)
        : rawSub
    const openRec = isRecord(raw.open) ? raw.open : null
    const view =
      openRec && typeof openRec.view === 'string' && PLUGIN_VIEW_ID.test(openRec.view.trim())
        ? openRec.view.trim()
        : undefined
    const params = view ? sanitizePluginParams(openRec?.params) : undefined
    const url = sanitizePluginUrl(raw.url)
    const item: WorkspacePageItem = {
      id: `${source.pluginId}/${source.entryId}/${i}:${rawRowId}`,
      title,
      ...(description ? { description } : {}),
      project: source.pluginTitle,
      status: source.entryTitle,
      target: 'plugin_result',
      pluginId: source.pluginId,
      entryId: source.entryId,
      rowId: rawRowId,
      ...(view ? { view } : {}),
      ...(params ? { params } : {}),
      ...(url ? { url } : {}),
    }
    out.push({
      kind: 'pluginAction',
      title,
      haystack: '',
      at: 0,
      item,
    })
  }
  return out
}

function projectConversationHitEntry(
  raw: unknown,
  sessionLookup: ReadonlyMap<string, IndexedEntry>,
  includeArchived = false,
): IndexedEntry | null {
  if (!isRecord(raw)) return null
  const hit = raw as unknown as ConversationHit
  if (!includeArchived && hit.archived === true) return null
  const sessionId = cleanHostItemId(hit.sessionId)
  if (!sessionId) return null
  const known = sessionLookup.get(sessionId)
  if (!known && hit.summary) {
    const projected = projectSessionEntry(hit.summary, includeArchived)
    if (!projected) return null
    const archived = hit.archived === true || projected.item.archived === true
    if (!includeArchived && archived) return null
    const snippet = cleanDisplayText(normalizeSearchSnippet(hit.snippet))
    const title = projected.item.title
    const description = snippet ?? projected.item.description
    const updatedAt = projected.item.updatedAt
    const status = archived ? 'archived' : projected.item.status
    const item: WorkspacePageItem = {
      id: sessionId,
      title,
      ...(description ? { description } : {}),
      ...(projected.item.project ? { project: projected.item.project } : {}),
      ...(status ? { status } : {}),
      ...(!archived && projected.item.unread ? { unread: true } : {}),
      ...(archived ? { archived: true } : {}),
      ...(updatedAt !== undefined ? { updatedAt } : {}),
      target: 'sessions',
    }
    return {
      kind: 'conversation',
      title,
      haystack: '',
      at: updatedAt ?? 0,
      item,
    }
  }
  const archived = hit.archived === true || known?.item.archived === true
  if (!includeArchived && archived) return null
  const snippet = cleanDisplayText(normalizeSearchSnippet(hit.snippet))
  const title = known?.item.title ?? sessionId
  const description = snippet ?? known?.item.description
  const updatedAt = known?.item.updatedAt
  const status = archived ? 'archived' : known?.item.status
  const item: WorkspacePageItem = {
    id: sessionId,
    title,
    ...(description ? { description } : {}),
    ...(known?.item.project ? { project: known.item.project } : {}),
    ...(status ? { status } : {}),
    ...(!archived && known?.item.unread ? { unread: true } : {}),
    ...(archived ? { archived: true } : {}),
    ...(updatedAt !== undefined ? { updatedAt } : {}),
    target: 'sessions',
  }
  return {
    kind: 'conversation',
    title,
    haystack: '',
    at: updatedAt ?? 0,
    item,
  }
}

function sortByRecency(entries: IndexedEntry[]): IndexedEntry[] {
  return [...entries].sort((a, b) => {
    const atDiff = b.at - a.at
    if (atDiff !== 0) return atDiff
    const targetDiff =
      TARGET_ORDER[a.item.target ?? 'sessions'] - TARGET_ORDER[b.item.target ?? 'sessions']
    if (targetDiff !== 0) return targetDiff
    return a.item.id.localeCompare(b.item.id)
  })
}

function mapHostEventKind(event: HostEvent): WorkspaceResourceKind | 'all' | null {
  if (!isRecord(event) || typeof event.type !== 'string') return null
  switch (event.type) {
    case 'session.summary':
    case 'session.removed':
      return 'sessions'
    case 'task.changed':
    case 'task.removed':
      return 'tasks'
    case 'routine.changed':
    case 'routine.removed':
    case 'routine.run':
      return 'routines'
    case 'artifacts.changed':
    case 'artifacts.version':
    case 'artifacts.seen':
    case 'artifacts.writing':
      return 'artifacts'
    case 'bot.changed':
    case 'bot.removed':
    case 'bot.request':
    case 'bot.requestsRemoved':
    case 'bot.channelsChanged':
      return 'bots'
    case 'plugins.changed':
      return 'plugins'
    case 'workflows.changed':
      return 'workflows'
    case 'projects.changed':
      return 'all'
    default:
      return null
  }
}

export class LiveWorkspaceIndex {
  private closed = false
  private readonly pageSize: number
  private readonly requestTimeoutMs: number
  private readonly caches = new Map<string, HostCache>()
  /** Hosts queried via `workspacePage` and their last observed online generation (null if offline). */
  private readonly watchedHosts = new Map<string, number | null>()
  private readonly activeTimers = new Set<() => void>()

  constructor(private readonly options: WorkspaceIndexOptions) {
    this.pageSize = Math.max(1, options.pageSize ?? WORKSPACE_PAGE_SIZE)
    this.requestTimeoutMs = Math.max(50, options.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS)
  }

  async handle(data: Record<string, unknown>): Promise<WorkspacePageResponse> {
    if (this.closed) throw new PreviewError('session_closed')
    const req = parseWorkspacePageRequest(data)
    let generation: number
    let port: HostRequester
    try {
      const bound = this.options.getPort(req.hostId)
      generation = bound.generation
      port = bound.port
    } catch (error) {
      throw new PreviewError(mapWorkspaceErrorCode(error))
    }

    // Track this host once queried so subsequent HostEvents and lifecycle transitions emit workspaceChanged.
    this.watchedHosts.set(req.hostId, generation)

    if (req.cursor && req.cursor.generation !== generation) {
      throw new PreviewError('conflict')
    }

    const offset = req.cursor?.offset ?? 0
    const entries =
      req.kind === 'search'
        ? await this.loadSearch(req.hostId, generation, port, req.query, req.includeArchived)
        : req.kind === 'conversations'
          ? await this.loadConversations(
              req.hostId,
              generation,
              port,
              req.query,
              req.includeArchived,
            )
          : req.kind === 'sessions' && req.includeArchived
            ? await this.loadSessionsWithArchived(req.hostId, generation, port, req.query)
            : await this.loadFilteredKind(req.hostId, generation, port, req.kind, req.query)

    this.assertStillCurrent(req.hostId, generation)

    const pageItems = entries.slice(offset, offset + this.pageSize).map((entry) => entry.item)
    const nextOffset = offset + this.pageSize
    return {
      action: 'workspacePage',
      hostId: req.hostId,
      kind: req.kind,
      items: pageItems,
      ...(nextOffset < entries.length ? { next: formatCursor(generation, nextOffset) } : {}),
      total: entries.length,
    }
  }

  onHostEvent(hostId: string, event: HostEvent): void {
    if (this.closed || !this.watchedHosts.has(hostId)) return
    const affected = mapHostEventKind(event)
    if (!affected) return
    const cache = this.caches.get(hostId)
    if (affected === 'all') {
      if (cache) {
        cache.kinds.clear()
        cache.inFlight.clear()
        cache.searchSources = undefined
      }
      this.options.onChanged(hostId)
      return
    }
    if (cache) {
      cache.kinds.delete(affected)
      cache.inFlight.delete(affected)
      if (affected === 'plugins') {
        cache.searchSources = undefined
      }
    }
    this.options.onChanged(hostId, affected)
  }

  syncGenerations(onlineHosts: ReadonlyMap<string, number>): void {
    if (this.closed) return
    for (const [hostId, cache] of [...this.caches]) {
      if (onlineHosts.get(hostId) !== cache.generation) {
        this.caches.delete(hostId)
      }
    }
    for (const [hostId, lastGen] of [...this.watchedHosts]) {
      const nextGen = onlineHosts.get(hostId) ?? null
      if (nextGen !== lastGen) {
        this.watchedHosts.set(hostId, nextGen)
        this.caches.delete(hostId)
        this.options.onChanged(hostId)
      }
    }
  }

  invalidateHost(hostId: string, nextGeneration: number | null): void {
    if (this.closed) return
    const hadCache = this.caches.delete(hostId)
    const watched = this.watchedHosts.has(hostId)
    if (watched) {
      this.watchedHosts.set(hostId, nextGeneration)
    }
    if (hadCache || watched) {
      this.options.onChanged(hostId)
    }
  }

  forgetHost(hostId: string): void {
    if (this.closed) return
    const hadCache = this.caches.delete(hostId)
    const wasWatched = this.watchedHosts.delete(hostId)
    if (hadCache || wasWatched) {
      this.options.onChanged(hostId)
    }
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    for (const cancel of [...this.activeTimers]) {
      cancel()
    }
    this.activeTimers.clear()
    this.caches.clear()
    this.watchedHosts.clear()
  }

  private assertStillCurrent(hostId: string, generation: number): void {
    if (this.closed) throw new PreviewError('session_closed')
    const current = this.options.currentGeneration(hostId)
    if (current === null) throw new PreviewError('agent_unavailable')
    if (current !== generation) throw new PreviewError('conflict')
  }

  private cacheFor(hostId: string, generation: number): HostCache {
    const existing = this.caches.get(hostId)
    if (existing && existing.generation === generation) return existing
    const created: HostCache = {
      generation,
      kinds: new Map(),
      inFlight: new Map(),
    }
    this.caches.set(hostId, created)
    return created
  }

  private async requestWithTimeout<M extends HostMethod>(
    port: HostRequester,
    method: M,
    params: HostParams<M>,
  ): Promise<HostResult<M>> {
    if (forbiddenToDevices(method, params) || REMOTE_HOST_ONLY_METHODS.has(method)) {
      throw new PreviewError('operation_restricted')
    }
    let timer: ReturnType<typeof setTimeout> | undefined
    let cancel: (() => void) | undefined
    try {
      return await Promise.race([
        port.request(method, params),
        new Promise<never>((_, reject) => {
          timer = setTimeout(() => {
            if (cancel) this.activeTimers.delete(cancel)
            reject(new PreviewError('request_failed'))
          }, this.requestTimeoutMs)
          cancel = () => {
            if (timer !== undefined) clearTimeout(timer)
            if (cancel) this.activeTimers.delete(cancel)
            reject(new PreviewError('session_closed'))
          }
          this.activeTimers.add(cancel)
        }),
      ])
    } catch (error) {
      throw new PreviewError(mapWorkspaceErrorCode(error))
    } finally {
      if (timer !== undefined) clearTimeout(timer)
      if (cancel) this.activeTimers.delete(cancel)
    }
  }

  private async loadKind(
    hostId: string,
    generation: number,
    port: HostRequester,
    kind: WorkspaceResourceKind,
  ): Promise<IndexedEntry[]> {
    const cache = this.cacheFor(hostId, generation)
    const cached = cache.kinds.get(kind)
    if (cached) return cached
    const pending = cache.inFlight.get(kind)
    if (pending) return pending

    const run = this.fetchKind(port, kind, cache)
      .then((entries) => {
        this.assertStillCurrent(hostId, generation)
        if (this.caches.get(hostId) === cache && cache.inFlight.get(kind) === run) {
          cache.kinds.set(kind, entries)
        }
        return entries
      })
      .finally(() => {
        if (cache.inFlight.get(kind) === run) {
          cache.inFlight.delete(kind)
        }
      })

    cache.inFlight.set(kind, run)
    return run
  }

  private async loadFilteredKind(
    hostId: string,
    generation: number,
    port: HostRequester,
    kind: WorkspaceResourceKind,
    query: string,
  ): Promise<IndexedEntry[]> {
    const entries = await this.loadKind(hostId, generation, port, kind)
    const words = queryWords(query)
    if (words.length === 0) return entries
    const matched = filterSearchEntries(entries, words)
    return sortSearchEntries(matched, query, words)
  }

  private async fetchArchivedSessions(port: HostRequester, query: string): Promise<IndexedEntry[]> {
    try {
      const raw = await this.requestWithTimeout(port, 'sessions.listArchived', {
        limit: MAX_ARCHIVED_SESSIONS,
        includeDescendants: true,
        ...(query ? { query } : {}),
      })
      const items = isRecord(raw) && Array.isArray(raw.items) ? raw.items : []
      const entries: IndexedEntry[] = []
      const seen = new Set<string>()
      for (const row of items.slice(0, MAX_ARCHIVED_SESSIONS)) {
        const summary = isRecord(row) ? row.summary : undefined
        const entry = projectSessionEntry(summary, true)
        if (!entry || seen.has(entry.item.id)) continue
        seen.add(entry.item.id)
        if (!entry.item.archived) {
          entry.item = {
            ...entry.item,
            archived: true,
            status: entry.item.status ?? 'archived',
            unread: undefined,
          }
        }
        entries.push(entry)
      }
      return entries
    } catch (error) {
      const code = mapWorkspaceErrorCode(error)
      if (isHostUnavailableError(code)) throw new PreviewError(code)
      if (code === 'unsupported_op' || code === 'operation_restricted') return []
      return []
    }
  }

  private async loadSessionsWithArchived(
    hostId: string,
    generation: number,
    port: HostRequester,
    query: string,
  ): Promise<IndexedEntry[]> {
    const [activeEntries, archivedEntries] = await Promise.all([
      this.loadKind(hostId, generation, port, 'sessions'),
      this.fetchArchivedSessions(port, query),
    ])
    this.assertStillCurrent(hostId, generation)
    const combined: IndexedEntry[] = [...activeEntries]
    const seen = new Set<string>(activeEntries.map((entry) => entry.item.id))
    for (const archived of archivedEntries) {
      if (seen.has(archived.item.id)) continue
      seen.add(archived.item.id)
      combined.push(archived)
    }
    const words = queryWords(query)
    if (words.length === 0) return sortByRecency(combined)
    return sortSearchEntries(filterSearchEntries(combined, words), query, words)
  }

  private async fetchPluginSearchResults(
    hostId: string,
    generation: number,
    port: HostRequester,
    sources: readonly RemotePluginSearchSource[],
    query: string,
  ): Promise<IndexedEntry[]> {
    const asked = query.trim().slice(0, PLUGIN_SEARCH_LIMITS.query)
    if (!asked || sources.length === 0) return []
    const locale = this.options.locale()
    const settled = await Promise.allSettled(
      sources.map(async (source) => {
        const result = await this.requestWithTimeout(port, 'plugins.slotSearch', {
          pluginId: source.pluginId,
          entryId: source.entryId,
          query: asked,
        })
        return { source, result }
      }),
    )
    this.assertStillCurrent(hostId, generation)
    const out: IndexedEntry[] = []
    for (let i = 0; i < settled.length; i++) {
      const item = settled[i]!
      const source = sources[i]!
      if (item.status === 'fulfilled') {
        out.push(...projectPluginSearchRows(source, item.value.result, locale))
        continue
      }
      const code = mapWorkspaceErrorCode(item.reason)
      if (isHostUnavailableError(code)) throw new PreviewError(code)
      if (code === 'unsupported_op') continue
      out.push(
        ...projectPluginSearchRows(
          source,
          { ok: false, error: { code: toPluginViewErrorCode(code) } },
          locale,
        ),
      )
    }
    return out
  }

  private async loadConversations(
    hostId: string,
    generation: number,
    port: HostRequester,
    query: string,
    includeArchived = false,
  ): Promise<IndexedEntry[]> {
    const words = queryWords(query)
    if (!longEnough(words)) return []
    const searchParams = includeArchived
      ? { query: words.join(' '), includeArchived: true }
      : { query: words.join(' ') }
    const [rawRes, cachedSessions] = await Promise.all([
      this.requestWithTimeout(port, 'sessions.search', searchParams),
      this.loadKind(hostId, generation, port, 'sessions').catch(() => [] as IndexedEntry[]),
    ])
    this.assertStillCurrent(hostId, generation)
    const hits = isRecord(rawRes) && Array.isArray(rawRes.hits) ? rawRes.hits : []
    const sessionLookup = new Map<string, IndexedEntry>(
      cachedSessions.map((entry) => [entry.item.id, entry]),
    )
    const entries: IndexedEntry[] = []
    const seen = new Set<string>()
    for (const rawHit of hits) {
      const entry = projectConversationHitEntry(rawHit, sessionLookup, includeArchived)
      if (!entry || seen.has(entry.item.id)) continue
      seen.add(entry.item.id)
      entries.push(entry)
    }
    entries.sort((a, b) => b.at - a.at || a.item.id.localeCompare(b.item.id))
    return entries
  }

  private async loadSearch(
    hostId: string,
    generation: number,
    port: HostRequester,
    query: string,
    includeArchived = false,
  ): Promise<IndexedEntry[]> {
    const words = queryWords(query)
    const wantConversation = longEnough(words)

    const kindResults = await Promise.allSettled(
      RESOURCE_KINDS.map((kind) => this.loadKind(hostId, generation, port, kind)),
    )
    const convPromise = wantConversation
      ? this.requestWithTimeout(
          port,
          'sessions.search',
          includeArchived
            ? { query: words.join(' '), includeArchived: true }
            : { query: words.join(' ') },
        )
          .then((res) => (isRecord(res) && Array.isArray(res.hits) ? res.hits : []))
          .catch((error: unknown) => {
            const code = mapWorkspaceErrorCode(error)
            if (isHostUnavailableError(code)) throw new PreviewError(code)
            return null
          })
      : Promise.resolve(null)
    const archivedPromise = includeArchived
      ? this.fetchArchivedSessions(port, query)
      : Promise.resolve([] as IndexedEntry[])
    const cache = this.cacheFor(hostId, generation)
    const pluginSources = cache.searchSources ?? []
    const pluginPromise =
      query.trim().length > 0 && pluginSources.length > 0
        ? this.fetchPluginSearchResults(hostId, generation, port, pluginSources, query)
        : Promise.resolve([] as IndexedEntry[])

    const [convHits, archivedSessions, pluginResults] = await Promise.all([
      convPromise,
      archivedPromise,
      pluginPromise,
    ])
    this.assertStillCurrent(hostId, generation)

    let succeeded = 0
    let firstFatalError: SafeErrorCode | null = null
    let firstError: SafeErrorCode | null = null
    const allMetadata: IndexedEntry[] = []
    const sessionLookup = new Map<string, IndexedEntry>()

    for (let i = 0; i < RESOURCE_KINDS.length; i++) {
      const kind = RESOURCE_KINDS[i]!
      const settled = kindResults[i]!
      if (settled.status === 'fulfilled') {
        succeeded += 1
        for (const entry of settled.value) {
          allMetadata.push(entry)
          if (kind === 'sessions') {
            sessionLookup.set(entry.item.id, entry)
          }
        }
      } else {
        const code = mapWorkspaceErrorCode(settled.reason)
        if (isHostUnavailableError(code)) {
          firstFatalError ??= code
        }
        firstError ??= code
      }
    }

    for (const archived of archivedSessions) {
      if (sessionLookup.has(archived.item.id)) continue
      sessionLookup.set(archived.item.id, archived)
      allMetadata.push(archived)
    }

    if (firstFatalError) {
      throw new PreviewError(firstFatalError)
    }
    if (succeeded === 0 && convHits === null && pluginResults.length === 0) {
      throw new PreviewError(firstError ?? 'request_failed')
    }

    if (words.length === 0) {
      return sortByRecency(allMetadata)
    }

    const matchedMeta = sortSearchEntries(filterSearchEntries(allMetadata, words), query, words)
    if ((!convHits || convHits.length === 0) && pluginResults.length === 0) {
      return matchedMeta
    }

    // Merge conversation hits with metadata session matches without mutating cached entries
    // or duplicating session IDs.
    const mergedMeta = matchedMeta.map((entry) => ({ ...entry }))
    const metaIndexBySessionId = new Map<string, number>()
    for (let i = 0; i < mergedMeta.length; i++) {
      const entry = mergedMeta[i]!
      if (entry.item.target === 'sessions') {
        metaIndexBySessionId.set(entry.item.id, i)
      }
    }

    const extraConversations: IndexedEntry[] = []
    const seenConvSessions = new Set<string>()
    for (const rawHit of convHits ?? []) {
      const hitEntry = projectConversationHitEntry(rawHit, sessionLookup, includeArchived)
      if (!hitEntry || seenConvSessions.has(hitEntry.item.id)) continue
      seenConvSessions.add(hitEntry.item.id)
      const existingIdx = metaIndexBySessionId.get(hitEntry.item.id)
      if (existingIdx !== undefined) {
        const existing = mergedMeta[existingIdx]!
        if (hitEntry.item.description) {
          mergedMeta[existingIdx] = {
            ...existing,
            item: { ...existing.item, description: hitEntry.item.description },
          }
        }
        continue
      }
      extraConversations.push(hitEntry)
    }

    extraConversations.sort((a, b) => b.at - a.at || a.item.id.localeCompare(b.item.id))
    return [...mergedMeta, ...extraConversations, ...pluginResults]
  }

  private async fetchKind(
    port: HostRequester,
    kind: WorkspaceResourceKind,
    cache?: HostCache,
  ): Promise<IndexedEntry[]> {
    switch (kind) {
      case 'sessions': {
        const raw = await this.requestWithTimeout(port, 'sessions.list', {
          excludeArchived: true,
        })
        const list = Array.isArray(raw) ? raw : []
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectSessionEntry(item)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'tasks': {
        const raw = await this.requestWithTimeout(port, 'tasks.list', undefined)
        const list = Array.isArray(raw) ? raw : []
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectTaskEntry(item)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'routines': {
        const raw = (await this.requestWithTimeout(port, 'routines.list', undefined)) as
          RoutineList | unknown
        const list = isRecord(raw) && Array.isArray(raw.routines) ? raw.routines : []
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectRoutineEntry(item)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'artifacts': {
        const raw = await this.requestWithTimeout(port, 'artifacts.list', { deleted: false })
        const list = Array.isArray(raw) ? raw : []
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectArtifactEntry(item)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'bots': {
        const raw = (await this.requestWithTimeout(port, 'bots.list', undefined)) as
          BotList | unknown
        const list = isRecord(raw) && Array.isArray(raw.bots) ? raw.bots : []
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectBotEntry(item)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'plugins': {
        const raw = await this.requestWithTimeout(port, 'plugins.list', undefined)
        const list = isRecord(raw) && Array.isArray(raw.plugins) ? raw.plugins : []
        const locale = this.options.locale()
        if (cache) {
          cache.searchSources = extractPluginSearchSources(list, locale)
        }
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectPluginEntry(item, locale)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'projects': {
        const raw = await this.requestWithTimeout(port, 'projects.list', undefined)
        const list = Array.isArray(raw) ? raw : []
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectProjectEntry(item)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
      case 'workflows': {
        const raw = await this.requestWithTimeout(port, 'workflows.list', undefined)
        const list = Array.isArray(raw) ? raw : []
        const locale = this.options.locale()
        const entries: IndexedEntry[] = []
        const seen = new Set<string>()
        for (const item of list.slice(0, MAX_INDEX_ITEMS)) {
          const entry = projectWorkflowEntry(item, locale)
          if (!entry || seen.has(entry.item.id)) continue
          seen.add(entry.item.id)
          entries.push(entry)
        }
        return sortByRecency(entries)
      }
    }
  }
}
