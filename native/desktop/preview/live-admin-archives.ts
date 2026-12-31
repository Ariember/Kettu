// Settings owns a separate, host-scoped cursor. Sidebar pages and their row
// handles remain unchanged while this list is filtered, grouped or restored.
import { createHash, randomInt, randomUUID } from 'node:crypto'
import { join } from 'node:path'
import {
  hasActiveBackgroundWork,
  type ArchivedSessionItem,
  type SessionSummary,
} from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { longEnough, queryWords } from '@shared/search-fold'
import type { ThreadEntry } from '@shared/thread'
import type { TaskSummary } from '@shared/workflow'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError } from './protocol'

type Target = {
  signature: string
  id: string
  subSessions: number
  deletable: boolean
  agent: AgentId
  project: string
  owner?: string
  ancestor?: string
  workBot?: string
}
type TranscriptMessage = { kind: string; text: string }
type Transcript = { key: number; older: number | null; rows: TranscriptMessage[] }

async function projectMessages(entries: ThreadEntry[]) {
  const { projectTranscriptEntries } = await import('./live-bots')
  const messages: TranscriptMessage[] = []
  // Reuse the Bot transcript's finite content projection. This view has no
  // attachment, tool payload, command, account or clipboard capability.
  for (let i = 0; i < entries.length; i += 60) {
    for (const entry of projectTranscriptEntries(entries.slice(i, i + 60))) {
      const text = redactLogText(entry.text)
      messages.push({ kind: entry.kind, text: cleanLabel(text) ? text : '••••' })
    }
  }
  return messages
}

function takeMessages(transcript: Transcript) {
  const { rows } = transcript
  let start = rows.length
  let bytes = 0
  while (start > 0 && rows.length - start < 60) {
    const n = Buffer.byteLength(JSON.stringify(rows[start - 1]!))
    if (bytes + n > 192 * 1024) break
    bytes += n
    start--
  }
  return rows.splice(start)
}
type Selected = { key: number; target: Target }
type Row = Record<string, unknown>
type Group = 'date' | 'project'
const PAGE_SIZE = 50
const QUERY_UNITS = 200
const REVIEW_MS = 60_000
// Inactive search grants expire even if the overlay closed without a follow-up request.
const SEARCH_GRANT_MS = 5 * 60_000
const MAX_SEARCH_ARCHIVES_ITEMS = 150
const MAX_SEARCH_ARCHIVES_BYTES = 1024 * 1024
const MAX_SEARCH_PROJECT_BYTES = 4096
const MAX_SEARCH_KEY = 0xffff_ffff_ffff
const SHA256_HEX = /^[0-9a-f]{64}$/

export interface SearchArchiveGrantResume {
  key: number
  id: string
  signature: string
  ancestor?: string
  agent: AgentId
  project: string
}

export interface SearchArchiveHistoryResume {
  key: number
  older: number
}

export interface SearchArchivesResume {
  revision: number
  ttlMs: number
  items: SearchArchiveGrantResume[]
  history?: SearchArchiveHistoryResume
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function parseSearchArchives(value: unknown): SearchArchivesResume {
  if (!isPlainObject(value)) throw new Error('Invalid search archives')
  for (const key of Object.keys(value)) {
    if (key !== 'revision' && key !== 'ttlMs' && key !== 'items' && key !== 'history') {
      throw new Error('Invalid search archives')
    }
  }
  const { revision, ttlMs, items: rawItems } = value
  if (!validCount(revision) || revision < 1) throw new Error('Invalid search archives')
  if (!validCount(ttlMs) || ttlMs > SEARCH_GRANT_MS) throw new Error('Invalid search archives')
  if (
    !Array.isArray(rawItems) ||
    rawItems.length < 1 ||
    rawItems.length > MAX_SEARCH_ARCHIVES_ITEMS
  ) {
    throw new Error('Invalid search archives')
  }
  const seenKeys = new Set<number>()
  const items: SearchArchiveGrantResume[] = []
  let approxBytes = 64
  for (const raw of rawItems) {
    if (!isPlainObject(raw)) throw new Error('Invalid search archives')
    for (const field of Object.keys(raw)) {
      if (
        field !== 'key' &&
        field !== 'id' &&
        field !== 'signature' &&
        field !== 'ancestor' &&
        field !== 'agent' &&
        field !== 'project'
      ) {
        throw new Error('Invalid search archives')
      }
    }
    const { key, id, signature: sig, agent, project } = raw
    if (!validCount(key) || key < 1 || key > MAX_SEARCH_KEY || seenKeys.has(key)) {
      throw new Error('Invalid search archives')
    }
    if (typeof id !== 'string' || parseEntryId(id) !== id) {
      throw new Error('Invalid search archives')
    }
    if (typeof sig !== 'string' || !SHA256_HEX.test(sig)) {
      throw new Error('Invalid search archives')
    }
    let ancestor: string | undefined
    if (Object.hasOwn(raw, 'ancestor')) {
      if (
        typeof raw.ancestor !== 'string' ||
        !SHA256_HEX.test(raw.ancestor) ||
        raw.ancestor === sig
      ) {
        throw new Error('Invalid search archives')
      }
      ancestor = raw.ancestor
    }
    if (typeof agent !== 'string' || !isAgentId(agent) || harnessOf(agent) === 'fake-agent') {
      throw new Error('Invalid search archives')
    }
    if (
      typeof project !== 'string' ||
      /[\p{Cc}\ud800-\udfff]/u.test(project) ||
      Buffer.byteLength(project, 'utf8') > MAX_SEARCH_PROJECT_BYTES
    ) {
      throw new Error('Invalid search archives')
    }
    approxBytes +=
      128 + id.length + sig.length + (ancestor?.length ?? 0) + agent.length + project.length
    if (approxBytes > MAX_SEARCH_ARCHIVES_BYTES) throw new Error('Invalid search archives')
    seenKeys.add(key)
    items.push({
      key,
      id,
      signature: sig,
      ...(ancestor !== undefined ? { ancestor } : {}),
      agent,
      project,
    })
  }
  let history: SearchArchiveHistoryResume | undefined
  if (Object.hasOwn(value, 'history')) {
    const rawHistory = value.history
    if (!isPlainObject(rawHistory)) throw new Error('Invalid search archives')
    for (const field of Object.keys(rawHistory)) {
      if (field !== 'key' && field !== 'older') throw new Error('Invalid search archives')
    }
    if (
      !validCount(rawHistory.key) ||
      !seenKeys.has(rawHistory.key) ||
      !validCount(rawHistory.older)
    ) {
      throw new Error('Invalid search archives')
    }
    history = { key: rawHistory.key, older: rawHistory.older }
  }
  if (ttlMs === 0) {
    if (!history || items.length !== 1 || items[0]!.key !== history.key) {
      throw new Error('Invalid search archives')
    }
  }
  const normalized: SearchArchivesResume = {
    revision,
    ttlMs,
    items,
    ...(history !== undefined ? { history } : {}),
  }
  if (Buffer.byteLength(JSON.stringify(normalized), 'utf8') > MAX_SEARCH_ARCHIVES_BYTES) {
    throw new Error('Invalid search archives')
  }
  return normalized
}

export function validateSearchArchives(value: unknown): void {
  parseSearchArchives(value)
}

function validCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}
function exact(request: Row, ...fields: string[]) {
  if (
    Object.keys(request).some(
      (key) => key !== 'action' && key !== 'request' && !fields.includes(key),
    )
  )
    throw new PreviewError('unexpected_field')
}
function cleanLabel(value: unknown) {
  if (
    typeof value !== 'string' ||
    /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-|\b(?:bearer|basic)\s+[a-z0-9._~+/=-]{8,}|\bsk-[\w-]{12,}|(?:api[_-]?key|access[_-]?token|secret|password)\s*[:=]|:\/\/\S+@/i.test(
      value,
    )
  )
    return ''
  return [
    ...value
      .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
      .trim()
      .replace(/\s+/g, ' '),
  ]
    .slice(0, 256)
    .join('')
}
function projectLabel(path: string | null) {
  if (!path) return ''
  return cleanLabel(path.split(/[\\/]/).filter(Boolean).at(-1))
}
function signature(s: SessionSummary) {
  return createHash('sha256')
    .update(
      JSON.stringify([
        s.id,
        s.origin,
        s.parentId,
        s.agentId,
        s.projectPath,
        s.projectOwner,
        s.scratch,
        s.archivedAt,
        s.updatedAt,
        s.title,
        s.bot?.botId,
        s.bot?.requestId,
      ]),
    )
    .digest('hex')
}

function archiveRoot(
  summary: SessionSummary,
  related: SessionSummary[],
): SessionSummary | undefined {
  const ancestors = new Map(related.map((s) => [s.id, s]))
  const seen = new Set<string>()
  let node: SessionSummary | undefined = summary
  while (node && !node.prepared && !seen.has(node.id)) {
    if (validCount(node.archivedAt)) return node
    if (!node.parentId) return
    seen.add(node.id)
    node = ancestors.get(node.parentId)
  }
  return
}

function deletable(s: SessionSummary) {
  return (
    !s.prepared &&
    s.permissionCount === 0 &&
    !s.workPending &&
    !hasActiveBackgroundWork(s) &&
    !s.directPermissionCount &&
    ['closed', 'failed', 'auth_required', 'ready'].includes(s.status) &&
    (s.origin !== 'bot_work' || !!s.bot?.botId)
  )
}

// Handles are usable only within the issuing host client. Neither cursors,
// project roots, session ids nor a delete target can be supplied by the view.
export class ArchivedLibrary {
  private readonly groupFile: string
  private group?: Group
  private readonly rows = new Map<number, Target>()
  private readonly projectRows = new Map<number, Target>()
  private readonly searchRows = new Map<number, Target>()
  private readonly archivedTasks = new Map<string, { projectName: string }>()
  private searchExpires = 0
  private history?: Transcript
  private readonly projects = new Map<number, string | null>()
  private readonly agents = new Map<number, AgentId>()
  private readonly projectKeys = new Map<string | null, number>()
  private readonly agentKeys = new Map<AgentId, number>()
  // A new local client must not reissue a stale renderer key at the same offset.
  private nextKey = randomInt(0x1000_0000, 0x8000_0000)
  private generation = 0
  private revision = 0
  private tasksRevision = 0
  private cursor: string | null = null
  private filters = ''
  private applying = false
  private reviewing = false
  private closed = false
  private removal?: { handle: string; expires: number; nonce: string; signature: string }
  private review?: {
    nonce: string
    expires: number
    selected: Selected[]
    families: Map<number, string>
  }
  constructor(
    private readonly ctx: ServiceContext,
    profile: string,
    private readonly onRestore: (summary: SessionSummary) => unknown,
  ) {
    this.groupFile = join(profile, 'archive-display.json')
  }

  close() {
    this.closed = true
    this.generation++
    this.rows.clear()
    this.projectRows.clear()
    this.searchRows.clear()
    this.archivedTasks.clear()
    this.searchExpires = 0
    this.history = undefined
    this.review = undefined
    this.removal = undefined
  }

  hasActiveState(): boolean {
    if (this.closed) return false
    if (
      this.applying ||
      this.reviewing ||
      this.rows.size > 0 ||
      this.projectRows.size > 0 ||
      this.archivedTasks.size > 0
    ) {
      return true
    }
    const now = Date.now()
    if (this.review !== undefined && now < this.review.expires) return true
    if (this.removal !== undefined && now < this.removal.expires) return true
    if (this.searchRows.size > 0 && now < this.searchExpires) return true
    if (this.history !== undefined) {
      if (!this.searchRows.has(this.history.key)) return true
      if (this.history.rows.length > 0 || this.history.older !== null) return true
    }
    return false
  }

  // Restores read-only archive search grants exported by the local Rust search
  // service so an already-shown overlay or opened transcript can continue
  // read(older: false/true) on the same (key, revision) after sidecar wake.
  // Never populates rows, projectRows, review, removal or archivedTasks.
  restoreSearchArchives(value: unknown): void {
    const parsed = parseSearchArchives(value)
    if (this.closed) throw new PreviewError('session_closed')
    if (this.applying) throw new PreviewError('session_busy')
    if (
      (this.rows.size > 0 || this.projectRows.size > 0) &&
      this.revision !== 0 &&
      this.revision !== parsed.revision
    ) {
      throw new PreviewError('conflict')
    }
    let maxKey = this.nextKey
    for (const item of parsed.items) {
      if (this.rows.has(item.key) || this.projectRows.has(item.key)) {
        throw new PreviewError('conflict')
      }
      if (item.key > maxKey) maxKey = item.key
    }
    const hadSearchHistory = this.history !== undefined && this.searchRows.has(this.history.key)
    this.searchRows.clear()
    for (const item of parsed.items) {
      this.searchRows.set(item.key, {
        id: item.id,
        signature: item.signature,
        ...(item.ancestor !== undefined ? { ancestor: item.ancestor } : {}),
        agent: item.agent,
        project: item.project,
        subSessions: 0,
        deletable: false,
      })
    }
    this.revision = parsed.revision
    this.nextKey = maxKey
    this.searchExpires = parsed.ttlMs > 0 ? Date.now() + parsed.ttlMs : 0
    if (parsed.history !== undefined) {
      this.history = { key: parsed.history.key, older: parsed.history.older, rows: [] }
    } else if (hadSearchHistory) {
      this.history = undefined
    }
  }

  private current(generation: number) {
    if (this.closed || generation !== this.generation) throw new PreviewError('session_closed')
  }

  private keyForProject(p: string | null) {
    let key = this.projectKeys.get(p)
    if (!key) {
      key = ++this.nextKey
      this.projectKeys.set(p, key)
      this.projects.set(key, p)
    }
    return key
  }
  private keyForAgent(a: AgentId) {
    let key = this.agentKeys.get(a)
    if (!key) {
      key = ++this.nextKey
      this.agentKeys.set(a, key)
      this.agents.set(key, a)
    }
    return key
  }

  private async loadGroup(): Promise<Group> {
    if (this.group) return this.group
    const [{ checkStore }, { readJsonFile }] = await Promise.all([
      import('./live-account'),
      import('../../../src/host-services/json-file'),
    ])
    await checkStore(this.groupFile)
    const saved = await readJsonFile(this.groupFile)
    if (saved.kind === 'missing') return 'date'
    if (saved.kind !== 'ok' || (saved.value !== 'date' && saved.value !== 'project'))
      throw new PreviewError('request_failed')
    return saved.value
  }

  private projectItem(item: ArchivedSessionItem) {
    const s = item.summary
    if (
      !s ||
      s.prepared ||
      !['user', 'bot_main', 'bot_work'].includes(s.origin) ||
      !isAgentId(s.agentId) ||
      harnessOf(s.agentId) === 'fake-agent' ||
      parseEntryId(s.id) === undefined ||
      !validCount(s.archivedAt) ||
      !validCount(s.updatedAt) ||
      !validCount(item.subSessionCount) ||
      typeof s.projectPath !== 'string'
    )
      throw new PreviewError('request_failed')
    const p = s.scratch || s.origin === 'bot_main' ? null : (s.projectOwner ?? s.projectPath)
    const key = ++this.nextKey
    const target: Target = {
      id: s.id,
      signature: signature(s),
      agent: s.agentId,
      project: s.projectPath,
      subSessions: item.subSessionCount,
      deletable: deletable(s),
      ...(s.origin === 'bot_work' && s.bot?.botId ? { workBot: s.bot.botId } : {}),
    }
    return {
      target,
      row: {
        key,
        title: cleanLabel(s.title),
        project: this.keyForProject(p),
        projectName:
          (p && cleanLabel(this.ctx.projectDirectory?.get?.(p)?.name)) || projectLabel(p),
        branch: cleanLabel(s.branch),
        ...(s.origin === 'bot_main' ? { mainBot: cleanLabel(s.bot?.botName) || 'Bot' } : {}),
        agent: harnessOf(s.agentId),
        archivedAt: s.archivedAt,
        parent: cleanLabel(item.parentTitle),
        subSessions: item.subSessionCount,
        deletable: target.deletable,
        ...(s.origin === 'bot_work' ? { bot: cleanLabel(s.bot?.botName) || 'Bot' } : {}),
      },
    }
  }

  private async list(request: Row) {
    const hasHandle = Object.hasOwn(request, 'projectHandle')
    exact(
      request,
      'query',
      'project',
      'agent',
      'more',
      'revision',
      ...(hasHandle ? ['projectHandle'] : []),
    )
    const { query, project, agent, more, revision, projectHandle } = request
    if (
      typeof query !== 'string' ||
      query.length > QUERY_UNITS ||
      /[\p{Cc}\ud800-\udfff]/u.test(query) ||
      typeof more !== 'boolean' ||
      !validCount(agent) ||
      !validCount(project) ||
      !validCount(revision)
    )
      throw new PreviewError('invalid_request')
    let resolvedProject = project
    if (hasHandle) {
      if (more || project !== 0) throw new PreviewError('invalid_request')
      if (projectHandle === null) {
        resolvedProject = this.keyForProject(null)
      } else if (
        typeof projectHandle === 'string' &&
        projectHandle.length > 0 &&
        projectHandle.length <= 64
      ) {
        const row = this.ctx.projectForPin(projectHandle)
        if (!row || row.archivedAt != null) throw new PreviewError('operation_restricted')
        resolvedProject = this.keyForProject(row.path)
      } else {
        throw new PreviewError('invalid_request')
      }
    }
    if (
      (resolvedProject !== 0 && !this.projects.has(resolvedProject)) ||
      (agent !== 0 && !this.agents.has(agent))
    )
      throw new PreviewError('operation_restricted')
    const filters = JSON.stringify([query, resolvedProject, agent])
    if (more && (!this.cursor || this.filters !== filters || revision !== this.revision))
      throw new PreviewError('conflict')
    const generation = ++this.generation
    this.searchRows.clear()
    this.searchExpires = 0
    this.history = undefined
    this.review = undefined
    this.removal = undefined
    const [result, group] = await Promise.all([
      this.ctx.port.request('sessions.listArchived', {
        limit: PAGE_SIZE,
        ...(more ? { cursor: this.cursor! } : {}),
        ...(query.trim() ? { query: query.trim() } : {}),
        ...(resolvedProject !== 0 ? { projectPath: this.projects.get(resolvedProject)! } : {}),
        ...(agent !== 0 ? { agentId: this.agents.get(agent)! } : {}),
      }),
      this.loadGroup(),
    ])
    this.current(generation)
    if (
      !result ||
      !Array.isArray(result.items) ||
      result.items.length > PAGE_SIZE ||
      !Array.isArray(result.agentFacets) ||
      !Array.isArray(result.projectFacets) ||
      !validCount(result.total) ||
      !validCount(result.totalArchived) ||
      result.total > result.totalArchived ||
      (result.nextCursor !== null &&
        (typeof result.nextCursor !== 'string' ||
          !result.nextCursor ||
          !result.items.length ||
          (more && result.nextCursor === this.cursor)))
    )
      throw new PreviewError('request_failed')
    const items = result.items.map((item) => this.projectItem(item))
    const ids = new Set(more ? [...this.rows.values()].map((row) => row.id) : [])
    for (const item of items) {
      if (ids.has(item.target.id)) throw new PreviewError('conflict')
      ids.add(item.target.id)
    }
    const projects = result.projectFacets.map(({ projectPath, count }) => {
      if ((projectPath !== null && typeof projectPath !== 'string') || !validCount(count))
        throw new PreviewError('request_failed')
      return {
        key: this.keyForProject(projectPath),
        label:
          (projectPath && cleanLabel(this.ctx.projectDirectory?.get?.(projectPath)?.name)) ||
          projectLabel(projectPath),
        count,
      }
    })
    const agents = result.agentFacets.map(({ agentId, count }) => {
      if (!isAgentId(agentId) || !validCount(count)) throw new PreviewError('request_failed')
      return { key: this.keyForAgent(agentId), label: cleanLabel(agentId), count }
    })
    if (!more) {
      this.rows.clear()
      this.projectRows.clear()
    }
    for (const { target, row } of items) this.rows.set(row.key, target)
    this.cursor = result.nextCursor
    this.filters = filters
    this.group = group
    return {
      action: 'archives',
      request: 'list',
      revision: ++this.revision,
      more: this.cursor !== null,
      group,
      projects,
      agents,
      ...(hasHandle ? { selectedProject: resolvedProject } : {}),
      total: result.total,
      totalArchived: result.totalArchived,
      items: items.map((item) => item.row),
    }
  }

  private selection(request: Row): Selected[] {
    if (
      !Array.isArray(request.keys) ||
      !request.keys.length ||
      request.keys.length > this.rows.size ||
      new Set(request.keys).size !== request.keys.length
    )
      throw new PreviewError('invalid_request')
    return request.keys.map((key) => {
      const target = validCount(key) && this.rows.get(key)
      if (!target) throw new PreviewError('operation_restricted')
      return { key, target }
    })
  }

  private async project(request: Row, generation: number) {
    exact(request, 'revision', 'handle')
    const handle = request.handle
    if (typeof handle !== 'string' || handle.length > 64) throw new PreviewError('invalid_request')
    const stored = this.ctx.projectDirectory?.forUnarchive(handle)
    if (!stored) throw new PreviewError('operation_restricted')
    const entries = []
    const seen = new Set<string>()
    let cursor: string | undefined
    for (let page = 0; page < 10; page++) {
      const result = await this.ctx.port.request('sessions.listArchived', {
        projectPath: stored.path,
        limit: 200,
        ...(cursor ? { cursor } : {}),
      })
      this.current(generation)
      const current = this.ctx.projectDirectory?.forUnarchive(handle)
      if (!current || current.path !== stored.path || current.archivedAt !== stored.archivedAt)
        throw new PreviewError('conflict')
      if (!Array.isArray(result.items) || result.items.length > 200)
        throw new PreviewError('request_failed')
      for (const item of result.items) {
        if (seen.has(item.summary.id)) continue
        if (item.summary.projectPath !== stored.path && item.summary.projectOwner !== stored.path)
          throw new PreviewError('conflict')
        seen.add(item.summary.id)
        entries.push(this.projectItem(item))
      }
      if (!result.nextCursor) break
      if (
        typeof result.nextCursor !== 'string' ||
        result.nextCursor === cursor ||
        !result.items.length
      )
        throw new PreviewError('request_failed')
      cursor = result.nextCursor
    }
    for (const [id, entry] of this.projectRows)
      if (entry.owner === handle) this.projectRows.delete(id)
    for (const { row, target } of entries)
      this.projectRows.set(row.key, { ...target, owner: handle })
    return {
      action: 'archives',
      request: 'project',
      handle,
      revision: this.revision,
      items: entries.map((item) => item.row),
    }
  }

  // sessions.search returns active and archived matches together. A result is
  // accepted only if the host marks it archived, the returned summary is its own,
  // and the current record or a proven ancestor is still archived. The handles
  // go into a separate read-only map, never the sidebar or mutation catalog.
  async searchGlobal(query: string) {
    if (this.closed) throw new PreviewError('session_closed')
    if (this.applying) throw new PreviewError('session_busy')
    if (
      typeof query !== 'string' ||
      query.length > QUERY_UNITS ||
      /[\p{Cc}\ud800-\udfff]/u.test(query) ||
      !longEnough(queryWords(query))
    )
      throw new PreviewError('invalid_request')
    this.searchRows.clear()
    this.searchExpires = 0
    this.history = undefined
    this.review = undefined
    this.removal = undefined
    const generation = ++this.generation
    const [result, titles] = await Promise.all([
      this.ctx.port.request('sessions.search', { query: query.trim(), includeArchived: true }),
      this.ctx.port.request('sessions.listArchived', { query: query.trim(), limit: PAGE_SIZE }),
    ])
    this.current(generation)
    if (
      !result ||
      !Array.isArray(result.hits) ||
      result.hits.length > 100 ||
      !Array.isArray(titles?.items) ||
      titles.items.length > PAGE_SIZE
    )
      throw new PreviewError('request_failed')
    const titleEntries = titles.items.map((item) => this.projectItem(item))
    const seen = new Set<string>()
    const hits = result.hits.filter((hit) => {
      const s = hit?.summary
      if (
        hit?.archived !== true ||
        !s ||
        s.id !== hit.sessionId ||
        parseEntryId(s.id) === undefined ||
        seen.has(s.id) ||
        s.prepared ||
        !['user', 'bot_main', 'bot_work'].includes(s.origin) ||
        !isAgentId(s.agentId) ||
        harnessOf(s.agentId) === 'fake-agent' ||
        (hit.role !== 'user' && hit.role !== 'agent') ||
        typeof hit.snippet !== 'string' ||
        (!validCount(s.archivedAt) && !s.parentId)
      )
        return false
      seen.add(s.id)
      return true
    })
    const entries = []
    for (let i = 0; i < hits.length; i += 8) {
      const batch = hits.slice(i, i + 8)
      const current = await Promise.all(
        batch.map((hit) => this.ctx.port.request('sessions.summary', { sessionId: hit.sessionId })),
      )
      this.current(generation)
      for (const [index, hit] of batch.entries()) {
        const { summary, related = [] } = current[index]!
        if (!summary || summary.prepared || signature(summary) !== signature(hit.summary!)) continue
        const root = archiveRoot(summary, related)
        if (!root) continue
        const item = this.projectItem({
          summary: { ...summary, archivedAt: root.archivedAt },
          parentTitle: null,
          subSessionCount: 0,
        })
        const target = {
          ...item.target,
          signature: signature(summary),
          ancestor: summary.id === root.id ? undefined : signature(root),
          deletable: false,
        }
        const row = {
          ...item.row,
          deletable: false,
          snippet: cleanLabel(redactLogText(hit.snippet)) || '••••',
          matches: validCount(hit.matches) && hit.matches > 0 ? hit.matches : 1,
        }
        entries.push({ target, row })
      }
    }
    this.current(generation)
    if (!this.revision) this.revision = 1
    this.searchExpires = Date.now() + SEARCH_GRANT_MS
    for (const { target, row } of [...entries, ...titleEntries])
      this.searchRows.set(row.key, { ...target, deletable: false })
    return {
      result,
      archives: {
        revision: this.revision,
        items: [...entries, ...titleEntries].map(({ row }) => ({
          key: row.key,
          title: row.title,
          projectName: row.projectName,
          agent: row.agent,
          ...('snippet' in row && 'matches' in row
            ? { snippet: row.snippet as string, matches: row.matches as number }
            : {}),
        })),
        more: titles.nextCursor != null,
      },
    }
  }

  private async read(request: Row, generation: number) {
    exact(request, 'revision', 'key', 'older')
    const { key, older } = request
    if (!validCount(key) || typeof older !== 'boolean') throw new PreviewError('invalid_request')
    if (
      this.searchRows.has(key) &&
      (!older || this.history?.key !== key) &&
      Date.now() >= this.searchExpires
    ) {
      if (this.history && this.searchRows.has(this.history.key)) this.history = undefined
      this.searchRows.clear()
      this.searchExpires = 0
      throw new PreviewError('conflict')
    }
    const target = this.rows.get(key) ?? this.projectRows.get(key) ?? this.searchRows.get(key)
    if (!target || (target.owner && !this.ctx.projectDirectory?.forUnarchive(target.owner)))
      throw new PreviewError('operation_restricted')
    await this.inspect(target, false, generation)
    this.current(generation)
    const sessionId = target.id
    let transcript = this.history
    if (!older) {
      const snap = await this.ctx.port.request('sessions.snapshot', { sessionId })
      this.current(generation)
      if (
        !snap?.session ||
        snap.session.id !== target.id ||
        snap.session.agentId !== target.agent ||
        snap.session.projectPath !== target.project ||
        !Array.isArray(snap.entries) ||
        (snap.older !== null && !validCount(snap.older))
      )
        throw new PreviewError('conflict')
      transcript = { key, rows: await projectMessages(snap.entries), older: snap.older }
    } else {
      if (!transcript || transcript.key !== key) throw new PreviewError('operation_restricted')
      if (!transcript.rows.length) {
        const before = transcript.older
        if (before === null) throw new PreviewError('operation_restricted')
        const page = await this.ctx.port.request('sessions.page', { sessionId, before })
        this.current(generation)
        if (
          !Array.isArray(page.entries) ||
          (page.older !== null && (!validCount(page.older) || page.older >= before))
        )
          throw new PreviewError('conflict')
        transcript = { key, rows: await projectMessages(page.entries), older: page.older }
      }
    }
    this.current(generation)
    await this.inspect(target, false, generation)
    this.current(generation)
    if (target.owner && !this.ctx.projectDirectory?.forUnarchive(target.owner))
      throw new PreviewError('conflict')
    const entries = takeMessages(transcript)
    this.history = transcript
    return {
      action: 'archives',
      request: 'read',
      key,
      revision: this.revision,
      entries,
      more: transcript.rows.length > 0 || transcript.older !== null,
    }
  }

  // projects.remove removes Kettu records, including archived children. It
  // must never take a path provided by the view or a former active project.
  private async inspectProject(handle: string, generation: number) {
    const directory = this.ctx.projectDirectory
    const saved = directory?.forUnarchive(handle)
    if (!saved || !directory || directory.remote) throw new PreviewError('operation_restricted')
    const [{ sameProjectPath }, sessions, projects] = await Promise.all([
      import('./live-projects'),
      this.ctx.port.request('sessions.list', {}),
      this.ctx.port.request('projects.list', undefined),
    ])
    this.current(generation)
    const current = directory.forUnarchive(handle)
    const same = (a: string, b: string) => sameProjectPath(a, b, directory.hostPlatform)
    const matches = projects.filter((project) => same(project.path, saved.path))
    const project = matches[0]
    if (
      !project ||
      matches.length !== 1 ||
      current?.path !== saved.path ||
      current.archivedAt !== saved.archivedAt ||
      project.path !== saved.path ||
      project.archivedAt !== saved.archivedAt
    )
      throw new PreviewError('conflict')
    const roots = project.folders ?? [project.path]
    if (!Array.isArray(roots) || !roots.length || !roots.some((root) => same(root, project.path)))
      throw new PreviewError('conflict')
    const owned = sessions.filter(
      (row) =>
        roots.some((root) => same(root, row.projectPath)) ||
        (row.projectOwner !== undefined && same(row.projectOwner, project.path)),
    )
    const running = (row: SessionSummary) =>
      ['running', 'starting', 'awaiting_permission'].includes(row.status) ||
      !!row.permissionCount ||
      !!row.directPermissionCount ||
      !!row.workPending ||
      hasActiveBackgroundWork(row)
    const affected = owned.filter(
      (s) =>
        !s.prepared && s.origin !== 'subagent' && s.origin !== 'task' && s.origin !== 'routine',
    )
    // Preserve the precise session set and work state shown in the review,
    // including extra project folders and currently active tasks.
    const state = owned
      .map((row) => JSON.stringify([signature(row), row.status, running(row)]))
      .sort()
    return {
      path: saved.path,
      sessions: affected.length,
      running: owned.filter(running).length,
      signature: JSON.stringify([saved.path, saved.archivedAt, project.name, roots, state]),
    }
  }

  private async inspect(target: Target, deleting: boolean, generation: number) {
    const { summary, related = [] } = await this.ctx.port.request('sessions.summary', {
      sessionId: target.id,
      ...(deleting ? { includeFamily: true } : {}),
    })
    this.current(generation)
    const root = summary && archiveRoot(summary, related)
    if (
      !summary ||
      !root ||
      signature(summary) !== target.signature ||
      (target.ancestor !== undefined
        ? deleting || signature(root) !== target.ancestor
        : root.id !== summary.id)
    )
      throw new PreviewError('conflict')
    if (!deleting) return ''
    if (!target.deletable || !deletable(summary) || related.length >= 200)
      throw new PreviewError('operation_restricted')
    const ancestors = new Set<string>()
    let parent = summary.parentId
    while (parent && !ancestors.has(parent)) {
      const entry = related.find((item) => item.id === parent)
      if (!entry) break
      if (entry.archivedAt != null) throw new PreviewError('conflict')
      ancestors.add(parent)
      parent = entry.parentId
    }
    const children = related.filter((item) => !ancestors.has(item.id))
    if (children.some((item) => !deletable(item))) throw new PreviewError('operation_restricted')
    if (children.filter((item) => item.origin !== 'subagent').length !== target.subSessions)
      throw new PreviewError('conflict')
    return JSON.stringify(children.map(signature).sort())
  }

  private projectArchivedTasks(rawList: readonly TaskSummary[]) {
    if (!Array.isArray(rawList)) throw new PreviewError('request_failed')
    const projected: {
      id: string
      title: string
      workflowName: string
      status: string
      projectName: string
      archivedAt: number
      stepDone: number
      stepTotal: number
    }[] = []
    for (const t of rawList) {
      if (!t || typeof t !== 'object') continue
      if (t.archivedAt === null || t.archivedAt === undefined) continue
      const id = parseEntryId(t.id)
      if (!id) continue
      const archivedAt =
        typeof t.archivedAt === 'number' && Number.isFinite(t.archivedAt)
          ? Math.trunc(t.archivedAt)
          : typeof t.updatedAt === 'number' && Number.isFinite(t.updatedAt)
            ? Math.trunc(t.updatedAt)
            : 0
      const rawPath = typeof t.projectPath === 'string' && t.projectPath ? t.projectPath : null
      const projectName =
        (rawPath && cleanLabel(this.ctx.projectDirectory?.get?.(rawPath)?.name)) ||
        projectLabel(rawPath)
      const status =
        t.status === 'running' ||
        t.status === 'done' ||
        t.status === 'dropped' ||
        t.status === 'cancelled'
          ? t.status
          : 'done'
      const steps: TaskSummary['steps'] = Array.isArray(t.steps) ? t.steps : []
      const stepDone = steps.filter((s) => s && typeof s === 'object' && s.state === 'done').length
      projected.push({
        id,
        title: cleanLabel(t.title) || id,
        workflowName: cleanLabel(t.workflowName) || '',
        status,
        projectName,
        archivedAt,
        stepDone,
        stepTotal: steps.length,
      })
    }
    projected.sort((a, b) => b.archivedAt - a.archivedAt)
    this.archivedTasks.clear()
    for (const item of projected) {
      this.archivedTasks.set(item.id, { projectName: item.projectName })
    }
    return projected
  }

  private async listArchivedTasks(request: Row) {
    exact(request)
    const rawList = await this.ctx.port.request('tasks.list', undefined)
    if (this.closed) throw new PreviewError('session_closed')
    const tasks = this.projectArchivedTasks(rawList)
    return {
      action: 'archives',
      request: 'listTasks',
      revision: ++this.tasksRevision,
      tasks,
    }
  }

  private async restoreArchivedTask(request: Row) {
    exact(request, 'taskId', 'confirmed')
    if (request.confirmed !== true) throw new PreviewError('operation_restricted')
    const taskId = parseEntryId(request.taskId)
    if (!taskId) throw new PreviewError('invalid_request')
    const tracked = this.archivedTasks.get(taskId)
    if (!tracked) throw new PreviewError('operation_restricted')
    const updated = await this.ctx.port.request('tasks.update', { taskId, archived: false })
    if (this.closed) throw new PreviewError('session_closed')
    if (
      !updated ||
      typeof updated !== 'object' ||
      updated.id !== taskId ||
      updated.archivedAt != null
    ) {
      throw new PreviewError('conflict')
    }
    const afterList = await this.ctx.port.request('tasks.list', undefined)
    if (this.closed) throw new PreviewError('session_closed')
    const tasks = this.projectArchivedTasks(afterList)
    if (tasks.some((t) => t.id === taskId)) throw new PreviewError('conflict')
    return {
      action: 'archives',
      request: 'restoreTask',
      revision: ++this.tasksRevision,
      taskId,
      projectName: tracked.projectName,
      tasks,
    }
  }

  async handle(request: Row) {
    if (this.closed) throw new PreviewError('session_closed')
    if (request.request === 'listTasks') return this.listArchivedTasks(request)
    if (request.request === 'restoreTask') return this.restoreArchivedTask(request)
    if (this.applying && !(this.reviewing && request.request === 'cancel'))
      throw new PreviewError('session_busy')
    if (request.request === 'list') return this.list(request)
    if (request.revision !== this.revision || !this.revision) throw new PreviewError('conflict')
    const generation = ++this.generation
    const prior = this.review
    const removal = this.removal
    this.review = undefined
    this.removal = undefined
    if (request.request !== 'read') this.history = undefined
    if (request.request === 'read') return this.read(request, generation)
    if (request.request === 'cancel') {
      exact(request, 'revision')
      this.searchRows.clear()
      this.searchExpires = 0
      return { action: 'archives', request: 'cancel', revision: this.revision }
    }
    this.searchRows.clear()
    this.searchExpires = 0
    if (request.request === 'project') return this.project(request, generation)
    this.applying = true
    try {
      if (request.request === 'reviewProject') {
        this.reviewing = true
        exact(request, 'revision', 'handle')
        const handle = request.handle
        if (typeof handle !== 'string' || !handle || handle.length > 64)
          throw new PreviewError('invalid_request')
        const before = await this.inspectProject(handle, generation)
        this.current(generation)
        const nonce = randomUUID()
        this.removal = {
          handle,
          nonce,
          expires: Date.now() + REVIEW_MS,
          signature: before.signature,
        }
        return {
          action: 'archives',
          request: 'reviewProject',
          revision: this.revision,
          nonce,
          handle,
          sessions: before.sessions,
          running: before.running,
        }
      }
      if (request.request === 'removeProject') {
        exact(request, 'revision', 'nonce', 'confirmed')
        if (
          !removal ||
          request.confirmed !== true ||
          request.nonce !== removal.nonce ||
          Date.now() >= removal.expires
        )
          throw new PreviewError('operation_restricted')
        const confirmed = await this.inspectProject(removal.handle, generation)
        this.current(generation)
        if (confirmed.signature !== removal.signature || Date.now() >= removal.expires)
          throw new PreviewError('conflict')
        await this.ctx.port.request('projects.remove', { path: confirmed.path })
        this.current(generation)
        const [{ sameProjectPath }, remaining] = await Promise.all([
          import('./live-projects'),
          this.ctx.port.request('projects.list', undefined),
        ])
        this.current(generation)
        if (
          !Array.isArray(remaining) ||
          remaining.some((p) =>
            sameProjectPath(p.path, confirmed.path, this.ctx.projectDirectory?.hostPlatform),
          )
        )
          throw new PreviewError('conflict')
        this.ctx.projectDirectory?.syncArchived(remaining)
        this.rows.clear()
        this.projectRows.clear()
        this.cursor = null
        return { action: 'archives', request: 'removeProject', revision: ++this.revision }
      }
      if (request.request === 'group') {
        exact(request, 'revision', 'group')
        if (request.group !== 'date' && request.group !== 'project')
          throw new PreviewError('invalid_request')
        const [{ checkStore }, { writeFileAtomic }] = await Promise.all([
          import('./live-account'),
          import('../../../src/host-services/json-file'),
        ])
        this.current(generation)
        await checkStore(this.groupFile)
        this.current(generation)
        await writeFileAtomic(this.groupFile, JSON.stringify(request.group), 0o600)
        this.current(generation)
        this.group = request.group
        return { action: 'archives', request: 'group', revision: this.revision, group: this.group }
      }
      if (request.request === 'review') {
        exact(request, 'revision', 'keys')
        this.reviewing = true
        const selected = this.selection(request)
        const families = new Map<number, string>()
        for (const { key, target } of selected)
          families.set(key, await this.inspect(target, true, generation))
        this.current(generation)
        const owners = new Set(
          selected.flatMap(({ target }) => (target.workBot ? [target.workBot] : [])),
        )
        const bots: string[] = []
        if (owners.size) {
          // Only currently listed Bots may receive a jump from this dialog.
          const listed = await this.ctx.port.request('bots.list', undefined)
          this.current(generation)
          for (const bot of listed.bots) {
            if (
              owners.delete(bot.id) &&
              parseEntryId(bot.id) !== undefined &&
              cleanLabel(redactLogText(bot.id)) === bot.id
            )
              bots.push(bot.id)
          }
        }
        const nonce = randomUUID()
        this.review = { nonce, selected, families, expires: Date.now() + REVIEW_MS }
        return {
          action: 'archives',
          request: 'review',
          nonce,
          revision: this.revision,
          keys: selected.map((s) => s.key),
          bots,
        }
      }
      const deleting = request.request === 'delete'
      if (!deleting && request.request !== 'restore') throw new PreviewError('invalid_request')
      exact(request, 'revision', 'confirmed', deleting ? 'nonce' : 'keys')
      if (request.confirmed !== true) throw new PreviewError('operation_restricted')
      if (deleting && (!prior || request.nonce !== prior.nonce || Date.now() >= prior.expires))
        throw new PreviewError('operation_restricted')
      const selected = deleting ? prior!.selected : this.selection(request)
      const done: number[] = []
      const restored: unknown[] = []
      for (const { key, target } of selected) {
        this.current(generation)
        const sessionId = target.id
        try {
          const family = await this.inspect(target, deleting, generation)
          this.current(generation)
          if (deleting && family !== prior!.families.get(key)) throw new PreviewError('conflict')
          if (deleting) await this.ctx.port.request('sessions.delete', { sessionId })
          else await this.ctx.port.request('sessions.unarchive', { sessionId })
          this.current(generation)
          const { summary } = await this.ctx.port.request('sessions.summary', { sessionId })
          this.current(generation)
          if (
            deleting
              ? summary !== null
              : !summary || summary.id !== sessionId || summary.archivedAt != null
          )
            throw new PreviewError('conflict')
          if (!deleting && summary?.origin === 'user') {
            const row = this.onRestore({ ...summary, title: cleanLabel(summary.title) || null })
            if (row) restored.push(row)
          }
          done.push(key)
        } catch {
          this.current(generation)
          // Report exactly how far a batch got. Stop at the first stale or
          // failed entry, never continue a destructive operation blindly.
          break
        }
      }
      this.rows.clear()
      this.projectRows.clear()
      this.cursor = null
      return {
        action: 'archives',
        request: request.request,
        revision: ++this.revision,
        done,
        total: selected.length,
        restored,
      }
    } finally {
      this.applying = false
      this.reviewing = false
    }
  }
}
