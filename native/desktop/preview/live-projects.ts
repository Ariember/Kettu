import { randomUUID } from 'node:crypto'
import path from 'node:path'
import { platform } from 'node:process'
import { createRedactor } from '@shared/log/redact'
import type { Platform } from '@shared/platform'
import {
  hasActiveBackgroundWork,
  isPinnedSessionSortMode,
  isSessionSortMode,
  MAX_PINNED_PROJECT_ORDER,
  PINNED_NO_PROJECT_KEY,
  type HostEvent,
  type NoProject,
  type PinnedSessionSortMode,
  type Project,
  type ProjectGroup,
  type SessionSortMode,
} from '@shared/agent-host'
import {
  isValidProjectGroupId,
  MAX_PROJECT_GROUPS,
  validateProjectGroupName,
} from '@shared/project-groups'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import { liveProject, projectPath } from './live-protocol'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

type ListedProject = Project & { handle?: string }

const PROJECT_NAME_MAX = 200
const CONTROL_OR_SURROGATE = /[\p{Cc}\ud800-\udfff]/u
const BIDI_OR_CONTROL = /[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu
const MAX_BROWSE_ROOTS = 32
const MAX_BROWSE_DIRS = 200
const MAX_BROWSE_LABEL_CHARS = 128
const ALLOWED_ROOT_KINDS: ReadonlySet<string> = new Set([
  'home',
  'desktop',
  'downloads',
  'documents',
  'drive',
  'root',
])
const redactBrowseText = createRedactor()

export interface SafeProjectGroup {
  id: string
  name: string
  order: number
}

export interface SafeProjectMeta {
  path: string
  name: string
  customName?: true
  missing: boolean
  pinnedAt?: number | null
  groupId?: string
  sessionSort?: SessionSortMode
  order?: number | null
  lastActivityAt?: number
}

export interface SafeArchivedProject {
  path: string
  name: string
  missing: boolean
  archivedAt: number
  handle: string
}

export interface SafeNoProjectMeta {
  pinnedAt: number | null
  sessionSort?: SessionSortMode
  pinnedSessionSort?: PinnedSessionSortMode
  pinnedProjectOrder?: string[]
}

interface Snapshot {
  groups: SafeProjectGroup[]
  projects: SafeProjectMeta[]
  archivedProjects: SafeArchivedProject[]
  noProject: SafeNoProjectMeta
}

export function projectKey(value: string, targetPlatform: Platform = platform): string {
  const api = targetPlatform === 'win32' ? path.win32 : path.posix
  const resolved = api.resolve(value)
  return targetPlatform === 'win32' ? resolved.toLowerCase() : resolved
}

export function sameProjectPath(
  a: string,
  b: string,
  targetPlatform: Platform = platform,
): boolean {
  if (!a || !b || !isAbsolutePath(a, targetPlatform) || !isAbsolutePath(b, targetPlatform))
    return false
  return projectKey(a, targetPlatform) === projectKey(b, targetPlatform)
}

function validPin(value: unknown): value is number | null {
  return value === null || (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0)
}

function validNonNegInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function validHandle(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 64
}

function checkFields(raw: Record<string, unknown>, allowed: readonly string[]): void {
  if (Object.keys(raw).some((key) => !allowed.includes(key))) {
    throw new PreviewError('unexpected_field')
  }
}

function activeProject(
  projects: Project[],
  targetPath: string,
  targetPlatform: Platform = platform,
): Project | undefined {
  const matches = projects.filter((project) =>
    sameProjectPath(project.path, targetPath, targetPlatform),
  )
  return matches.length === 1 && matches[0]?.archivedAt == null ? matches[0] : undefined
}

function archivedProject(
  projects: Project[],
  targetPath: string,
  targetPlatform: Platform = platform,
): Project | undefined {
  const matches = projects.filter((project) =>
    sameProjectPath(project.path, targetPath, targetPlatform),
  )
  return matches.length === 1 && validNonNegInt(matches[0]?.archivedAt) ? matches[0] : undefined
}

function projectGroup(raw: unknown): SafeProjectGroup {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const record = raw as Record<string, unknown>
  if (!isValidProjectGroupId(record.id) || CONTROL_OR_SURROGATE.test(record.id)) {
    throw new PreviewError('request_failed')
  }
  const checkedName = validateProjectGroupName(record.name)
  if (!checkedName.ok || CONTROL_OR_SURROGATE.test(checkedName.name)) {
    throw new PreviewError('request_failed')
  }
  if (!validNonNegInt(record.order)) {
    throw new PreviewError('request_failed')
  }
  return { id: record.id, name: checkedName.name, order: record.order }
}

function projectGroups(raw: unknown): SafeProjectGroup[] {
  if (!Array.isArray(raw) || raw.length > MAX_PROJECT_GROUPS) {
    throw new PreviewError('request_failed')
  }
  const seen = new Set<string>()
  const out: Array<{ group: SafeProjectGroup; index: number }> = []
  for (const [index, entry] of raw.entries()) {
    const group = projectGroup(entry)
    if (seen.has(group.id)) throw new PreviewError('conflict')
    seen.add(group.id)
    out.push({ group, index })
  }
  out.sort((a, b) => a.group.order - b.group.order || a.index - b.index)
  return out.map(({ group }, order) => ({ id: group.id, name: group.name, order }))
}

function projectMeta(raw: Project, validGroupIds: ReadonlySet<string>): SafeProjectMeta {
  if (
    typeof raw.path !== 'string' ||
    !raw.path ||
    typeof raw.name !== 'string' ||
    typeof raw.missing !== 'boolean'
  ) {
    throw new PreviewError('request_failed')
  }
  if (raw.pinnedAt !== undefined && !validPin(raw.pinnedAt)) {
    throw new PreviewError('request_failed')
  }
  const groupId =
    isValidProjectGroupId(raw.groupId) && validGroupIds.has(raw.groupId) ? raw.groupId : undefined
  const sessionSort = isSessionSortMode(raw.sessionSort) ? raw.sessionSort : undefined
  const order = raw.order === null || validNonNegInt(raw.order) ? raw.order : undefined
  const lastActivityAt = validNonNegInt(raw.lastActivityAt) ? raw.lastActivityAt : undefined
  return {
    path: raw.path,
    name: raw.name,
    ...(raw.customName === true && { customName: true as const }),
    missing: raw.missing,
    ...(raw.pinnedAt !== undefined && { pinnedAt: raw.pinnedAt }),
    ...(groupId !== undefined && { groupId }),
    ...(sessionSort !== undefined && { sessionSort }),
    ...(order !== undefined && { order }),
    ...(lastActivityAt !== undefined && { lastActivityAt }),
  }
}

function projectNoProject(
  raw: NoProject | unknown,
  activeByKey: ReadonlyMap<string, string>,
  targetPlatform: Platform = platform,
): SafeNoProjectMeta {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const record = raw as Record<string, unknown>
  if (!validPin(record.pinnedAt)) {
    throw new PreviewError('request_failed')
  }
  const sessionSort = isSessionSortMode(record.sessionSort) ? record.sessionSort : undefined
  const pinnedSessionSort = isPinnedSessionSortMode(record.pinnedSessionSort)
    ? record.pinnedSessionSort
    : undefined
  let pinnedProjectOrder: string[] | undefined
  if (Array.isArray(record.pinnedProjectOrder)) {
    const seen = new Set<string>()
    const filtered: string[] = []
    for (const entry of record.pinnedProjectOrder) {
      if (typeof entry !== 'string' || !entry) continue
      if (entry === PINNED_NO_PROJECT_KEY) {
        if (!seen.has(entry)) {
          seen.add(entry)
          filtered.push(entry)
        }
      } else if (isAbsolutePath(entry, targetPlatform)) {
        const key = projectKey(entry, targetPlatform)
        const canonical = activeByKey.get(key)
        if (canonical && !seen.has(key)) {
          seen.add(key)
          filtered.push(canonical)
        }
      }
      if (filtered.length >= MAX_PINNED_PROJECT_ORDER) break
    }
    if (filtered.length > 0) pinnedProjectOrder = filtered
  }
  return {
    pinnedAt: record.pinnedAt,
    ...(sessionSort !== undefined && { sessionSort }),
    ...(pinnedSessionSort !== undefined && { pinnedSessionSort }),
    ...(pinnedProjectOrder !== undefined && { pinnedProjectOrder }),
  }
}

function validateGroupNameInput(raw: unknown): string {
  if (typeof raw !== 'string' || CONTROL_OR_SURROGATE.test(raw)) {
    throw new PreviewError('invalid_request')
  }
  const checked = validateProjectGroupName(raw)
  if (!checked.ok) throw new PreviewError('invalid_request')
  return checked.name
}

function validateProjectNameInput(raw: unknown): string | null {
  if (raw === null) return null
  if (typeof raw !== 'string' || raw.includes('\0') || CONTROL_OR_SURROGATE.test(raw)) {
    throw new PreviewError('invalid_request')
  }
  if (raw.trim().length > PROJECT_NAME_MAX) {
    throw new PreviewError('invalid_request')
  }
  return raw
}

interface ArchivedEntry {
  path: string
  archivedAt: number
  handle: string
}

// Only catalog, add, restore and confirmed unarchive may register active roots.
// Archived entries stay in a separate handle table and never grant folder access.
export class ProjectDirectory {
  private readonly projects = new Map<string, ListedProject>()
  private readonly archived = new Map<string, ArchivedEntry>()

  constructor(
    readonly hostPlatform: Platform = platform,
    readonly remote = false,
  ) {}

  get(targetPath: string): ListedProject | undefined {
    if (!targetPath || !isAbsolutePath(targetPath, this.hostPlatform)) return undefined
    const row = this.projects.get(projectKey(targetPath, this.hostPlatform))
    return row && row.archivedAt == null ? row : undefined
  }

  track(project: Project): ListedProject {
    if (
      project.archivedAt != null ||
      !project.path ||
      !isAbsolutePath(project.path, this.hostPlatform)
    ) {
      throw new PreviewError('project_unavailable')
    }
    if (project.pinnedAt !== undefined && !validPin(project.pinnedAt)) {
      throw new PreviewError('request_failed')
    }
    const key = projectKey(project.path, this.hostPlatform)
    this.archived.delete(key)
    const handle = project.pinnedAt === undefined ? undefined : randomUUID()
    const row = { ...project, handle }
    this.projects.set(key, row)
    return row
  }

  catalog(projects: Project[]) {
    const seen = new Set<string>()
    return projects.flatMap((project) => {
      if (!project.path || !isAbsolutePath(project.path, this.hostPlatform)) {
        throw new PreviewError('request_failed')
      }
      const key = projectKey(project.path, this.hostPlatform)
      if (seen.has(key)) throw new PreviewError('conflict')
      seen.add(key)
      return project.archivedAt == null ? [liveProject(this.track(project))] : []
    })
  }

  forPin(handle: string): ListedProject | undefined {
    for (const row of this.projects.values()) {
      if (row.archivedAt == null && row.handle === handle) return row
    }
  }

  revoke(targetPath: string): void {
    if (!targetPath || !isAbsolutePath(targetPath, this.hostPlatform)) return
    const key = projectKey(targetPath, this.hostPlatform)
    const row = this.projects.get(key)
    if (row) {
      row.handle = undefined
      row.archivedAt = row.archivedAt ?? 0
      this.projects.delete(key)
    }
  }

  // Revokes already-tracked roots reported as archived; never adds unknown roots.
  revokeArchived(projects: Project[]): void {
    for (const project of projects) {
      if (project && typeof project.path === 'string' && project.archivedAt != null) {
        this.revoke(project.path)
      }
    }
  }

  // Tracks opaque connection-local handles for archived projects without registering active roots.
  syncArchived(projects: Project[]): SafeArchivedProject[] {
    const nextKeys = new Set<string>()
    const out: SafeArchivedProject[] = []
    for (const project of projects) {
      if (!project || typeof project !== 'object' || project.archivedAt == null) continue
      if (
        typeof project.path !== 'string' ||
        !isAbsolutePath(project.path, this.hostPlatform) ||
        typeof project.name !== 'string' ||
        typeof project.missing !== 'boolean' ||
        !validNonNegInt(project.archivedAt)
      ) {
        throw new PreviewError('request_failed')
      }
      const key = projectKey(project.path, this.hostPlatform)
      if (nextKeys.has(key)) throw new PreviewError('conflict')
      nextKeys.add(key)
      this.revoke(project.path)
      const prev = this.archived.get(key)
      const entry: ArchivedEntry =
        prev && prev.path === project.path && prev.archivedAt === project.archivedAt
          ? prev
          : { path: project.path, archivedAt: project.archivedAt, handle: randomUUID() }
      this.archived.set(key, entry)
      out.push({
        path: project.path,
        name: project.name,
        missing: project.missing,
        archivedAt: project.archivedAt,
        handle: entry.handle,
      })
    }
    for (const key of this.archived.keys()) {
      if (!nextKeys.has(key)) this.archived.delete(key)
    }
    out.sort((a, b) => b.archivedAt - a.archivedAt || a.name.localeCompare(b.name))
    return out
  }

  forUnarchive(handle: string): ArchivedEntry | undefined {
    for (const [key, entry] of this.archived.entries()) {
      if (entry.handle === handle) {
        return this.projects.has(key) ? undefined : entry
      }
    }
  }

  clearArchived(): void {
    this.archived.clear()
  }
}

interface BrowseTarget {
  path: string
  name: string
}

function sanitizeBrowseLabel(value: unknown, fallback: string): string {
  if (typeof value !== 'string') return fallback
  const cleaned = value
    .replace(BIDI_OR_CONTROL, ' ')
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/\s+/g, ' ')
    .trim()
  const redacted = redactBrowseText(cleaned)
  const chars = Array.from(redacted)
  const bounded =
    chars.length <= MAX_BROWSE_LABEL_CHARS
      ? redacted
      : chars.slice(0, MAX_BROWSE_LABEL_CHARS).join('')
  return bounded || fallback
}

function validBrowseDirName(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= PROJECT_NAME_MAX &&
    value !== '.' &&
    value !== '..' &&
    !/[\\/]/u.test(value) &&
    !/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]/u.test(value)
  )
}

export class ProjectsService {
  // LiveServices serializes these requests. A newer host event may invalidate
  // an outstanding read, but can never confirm the write on its own.
  private reading?: { path: string; changed?: number | null; invalid?: boolean }
  private readonly browseRoots = new Map<string, BrowseTarget>()
  private readonly browseEntries = new Map<string, BrowseTarget>()
  private browseCurrent?: BrowseTarget & { handle: string }
  private browseParent?: BrowseTarget & { handle: string }
  private handling = false
  private subscribed = false
  private closed = false
  private eventSeq = 0

  constructor(private readonly ctx: ServiceContext) {}

  async close(): Promise<void> {
    this.closed = true
    this.subscribed = false
    this.clearBrowse()
    this.ctx.projectDirectory?.clearArchived()
  }

  private get hostPlatform(): Platform {
    return this.ctx.projectDirectory?.hostPlatform ?? platform
  }

  private get isRemote(): boolean {
    return this.ctx.projectDirectory?.remote === true
  }

  private clearBrowse(): void {
    this.browseRoots.clear()
    this.browseEntries.clear()
    this.browseCurrent = undefined
    this.browseParent = undefined
  }

  private lookupBrowseHandle(handle: string): BrowseTarget | undefined {
    if (this.browseCurrent?.handle === handle) return this.browseCurrent
    if (this.browseParent?.handle === handle) return this.browseParent
    return this.browseEntries.get(handle) ?? this.browseRoots.get(handle)
  }

  receive(event: HostEvent): void {
    if (this.closed || event.type !== 'projects.changed') return
    this.eventSeq += 1
    this.ctx.projectDirectory?.revokeArchived(event.projects)
    if (this.reading) {
      const current = activeProject(event.projects, this.reading.path, this.hostPlatform)
      if (!current || !validPin(current.pinnedAt)) this.reading.invalid = true
      else this.reading.changed = current.pinnedAt
    }
    if (this.subscribed && !this.handling) {
      this.ctx.emit(0, { event: 'changed' })
    }
  }

  private authorize(handle: unknown): { handle: string; row: ListedProject; path: string } {
    if (!validHandle(handle)) throw new PreviewError('invalid_request')
    const row = this.ctx.projectForPin(handle)
    if (!row || row.archivedAt != null) throw new PreviewError('project_unavailable')
    return { handle, row, path: projectPath(row.path, this.hostPlatform) }
  }

  private async readPin(targetPath: string) {
    this.reading = { path: targetPath }
    try {
      const projects = await this.ctx.port.request('projects.list', undefined)
      const current = activeProject(projects, targetPath, this.hostPlatform)
      if (!current) throw new PreviewError('project_unavailable')
      if (!validPin(current.pinnedAt)) throw new PreviewError('request_failed')
      const { invalid, changed } = this.reading
      if (invalid || (changed !== undefined && changed !== current.pinnedAt))
        throw new PreviewError('conflict')
      return current.pinnedAt
    } finally {
      this.reading = undefined
    }
  }

  private async verifyActive(target: {
    handle: string
    row: ListedProject
    path: string
  }): Promise<Project> {
    const seqBefore = this.eventSeq
    const projects = await this.ctx.port.request('projects.list', undefined)
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.eventSeq !== seqBefore) throw new PreviewError('conflict')
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    const current = activeProject(projects, target.path, this.hostPlatform)
    if (!current) throw new PreviewError('project_unavailable')
    return current
  }

  private async readGroups(): Promise<SafeProjectGroup[]> {
    const raw = await this.ctx.port.request('projects.groups', undefined)
    return projectGroups(raw)
  }

  private async readSnapshot(): Promise<Snapshot> {
    for (let attempt = 0; attempt < 2; attempt++) {
      if (this.closed) throw new PreviewError('operation_restricted')
      const seqBefore = this.eventSeq
      const [rawProjects, rawGroups, rawNoProject] = await Promise.all([
        this.ctx.port.request('projects.list', undefined),
        this.ctx.port.request('projects.groups', undefined),
        this.ctx.port.request('projects.noProject', undefined),
      ])
      if (this.closed) throw new PreviewError('operation_restricted')
      if (this.eventSeq !== seqBefore) {
        if (attempt === 0) continue
        throw new PreviewError('conflict')
      }
      if (!Array.isArray(rawProjects)) throw new PreviewError('request_failed')
      const groups = projectGroups(rawGroups)
      const validGroupIds = new Set(groups.map((group) => group.id))
      const seen = new Set<string>()
      const activeByKey = new Map<string, string>()
      const projects: SafeProjectMeta[] = []
      for (const project of rawProjects) {
        if (
          !project ||
          typeof project !== 'object' ||
          typeof project.path !== 'string' ||
          !isAbsolutePath(project.path, this.hostPlatform)
        ) {
          throw new PreviewError('request_failed')
        }
        const key = projectKey(project.path, this.hostPlatform)
        if (seen.has(key)) throw new PreviewError('conflict')
        seen.add(key)
        if (project.archivedAt != null) continue
        activeByKey.set(key, project.path)
        projects.push(projectMeta(project, validGroupIds))
      }
      const archivedProjects = this.ctx.projectDirectory
        ? this.ctx.projectDirectory.syncArchived(rawProjects)
        : []
      const noProject = projectNoProject(rawNoProject, activeByKey, this.hostPlatform)
      return { groups, projects, archivedProjects, noProject }
    }
    throw new PreviewError('conflict')
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0 || !data || typeof data !== 'object' || Array.isArray(data))
      throw new PreviewError('invalid_request')
    const raw = data as Record<string, unknown>
    const { action } = raw
    this.handling = true
    try {
      switch (action) {
        case 'pin':
          return await this.handlePin(raw)
        case 'list':
          return await this.handleList(raw)
        case 'createGroup':
          return await this.handleCreateGroup(raw)
        case 'renameGroup':
          return await this.handleRenameGroup(raw)
        case 'deleteGroup':
          return await this.handleDeleteGroup(raw)
        case 'reorderGroups':
          return await this.handleReorderGroups(raw)
        case 'move':
          return await this.handleMove(raw)
        case 'update':
          return await this.handleUpdate(raw)
        case 'setSessionSort':
          return await this.handleSetSessionSort(raw)
        case 'setPinnedOrder':
          return await this.handleSetPinnedOrder(raw)
        case 'rescan':
          return await this.handleRescan(raw)
        case 'archive':
          return await this.handleArchive(raw)
        case 'unarchive':
          return await this.handleUnarchive(raw)
        case 'browseRoots':
          return await this.handleBrowseRoots(raw)
        case 'browseDir':
          return await this.handleBrowseDir(raw)
        case 'chooseFolder':
          return await this.handleChooseFolder(raw)
        default:
          throw new PreviewError('unsupported_op')
      }
    } finally {
      this.handling = false
    }
  }

  private async handlePin(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'pinned'])
    const { handle, pinned } = raw
    if (!validHandle(handle) || typeof pinned !== 'boolean')
      throw new PreviewError('invalid_request')
    const row = this.ctx.projectForPin(handle)
    if (!row || row.archivedAt != null) throw new PreviewError('project_unavailable')
    const targetPath = projectPath(row.path, this.hostPlatform)
    const before = await this.readPin(targetPath)
    if (this.ctx.projectForPin(handle) !== row || before !== row.pinnedAt)
      throw new PreviewError('conflict')
    await this.ctx.port.request('projects.pin', { path: targetPath, pinned })
    // projects.pin returns void, and projects.changed can precede a failed reply.
    const after = await this.readPin(targetPath)
    if (this.ctx.projectForPin(handle) !== row || (after !== null) !== pinned)
      throw new PreviewError('conflict')
    row.pinnedAt = after
    return { action: 'pin', project: liveProject(row) }
  }

  private async handleList(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action'])
    const snapshot = await this.readSnapshot()
    this.subscribed = true
    return { action: 'list', ...snapshot }
  }

  private async handleCreateGroup(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'name', 'handle'])
    const name = validateGroupNameInput(raw.name)
    const target = raw.handle === undefined ? undefined : this.authorize(raw.handle)
    if (target) {
      await this.verifyActive(target)
    }
    const createdRaw: ProjectGroup = await this.ctx.port.request('projects.createGroup', { name })
    const group = projectGroup(createdRaw)
    if (target) {
      if (this.ctx.projectForPin(target.handle) !== target.row) {
        throw new PreviewError('conflict')
      }
      await this.ctx.port.request('projects.move', {
        path: target.path,
        before: null,
        groupId: group.id,
      })
    }
    const snapshot = await this.readSnapshot()
    if (!snapshot.groups.some((entry) => entry.id === group.id)) {
      throw new PreviewError('conflict')
    }
    if (target) {
      if (this.ctx.projectForPin(target.handle) !== target.row) {
        throw new PreviewError('conflict')
      }
      const moved = snapshot.projects.find((entry) =>
        sameProjectPath(entry.path, target.path, this.hostPlatform),
      )
      if (!moved || moved.groupId !== group.id) {
        throw new PreviewError('conflict')
      }
    }
    return { action: 'createGroup', group, ...snapshot }
  }

  private async handleRenameGroup(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'id', 'name'])
    const id = raw.id
    if (!isValidProjectGroupId(id) || CONTROL_OR_SURROGATE.test(id)) {
      throw new PreviewError('invalid_request')
    }
    const name = validateGroupNameInput(raw.name)
    const existing = await this.readGroups()
    if (!existing.some((group) => group.id === id)) {
      throw new PreviewError('not_found')
    }
    const renamedRaw: ProjectGroup = await this.ctx.port.request('projects.renameGroup', {
      id,
      name,
    })
    const group = projectGroup(renamedRaw)
    if (group.id !== id || group.name !== name) {
      throw new PreviewError('conflict')
    }
    const snapshot = await this.readSnapshot()
    const confirmed = snapshot.groups.find((entry) => entry.id === id)
    if (!confirmed || confirmed.name !== name) {
      throw new PreviewError('conflict')
    }
    return { action: 'renameGroup', group: confirmed, ...snapshot }
  }

  private async handleDeleteGroup(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'id'])
    const id = raw.id
    if (!isValidProjectGroupId(id) || CONTROL_OR_SURROGATE.test(id)) {
      throw new PreviewError('invalid_request')
    }
    const existing = await this.readGroups()
    if (!existing.some((group) => group.id === id)) {
      throw new PreviewError('not_found')
    }
    await this.ctx.port.request('projects.deleteGroup', { id })
    const snapshot = await this.readSnapshot()
    if (snapshot.groups.some((entry) => entry.id === id)) {
      throw new PreviewError('conflict')
    }
    return { action: 'deleteGroup', id, ...snapshot }
  }

  private async handleReorderGroups(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'ids'])
    const rawIds = raw.ids
    if (!Array.isArray(rawIds) || rawIds.length === 0 || rawIds.length > MAX_PROJECT_GROUPS) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<string>()
    const ids: string[] = []
    for (const entry of rawIds) {
      if (!isValidProjectGroupId(entry) || CONTROL_OR_SURROGATE.test(entry) || seen.has(entry)) {
        throw new PreviewError('invalid_request')
      }
      seen.add(entry)
      ids.push(entry)
    }
    const existing = await this.readGroups()
    const known = new Set(existing.map((group) => group.id))
    if (ids.some((id) => !known.has(id))) {
      throw new PreviewError('not_found')
    }
    await this.ctx.port.request('projects.reorderGroups', { ids })
    const snapshot = await this.readSnapshot()
    return { action: 'reorderGroups', ...snapshot }
  }

  private async handleMove(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'beforeHandle', 'groupId'])
    if (raw.beforeHandle === undefined && raw.groupId === undefined) {
      throw new PreviewError('invalid_request')
    }
    const target = this.authorize(raw.handle)
    const beforeTarget =
      raw.beforeHandle === undefined || raw.beforeHandle === null
        ? null
        : this.authorize(raw.beforeHandle)
    if (beforeTarget && sameProjectPath(beforeTarget.path, target.path, this.hostPlatform)) {
      throw new PreviewError('invalid_request')
    }
    let groupId: string | null | undefined
    if (raw.groupId !== undefined) {
      if (raw.groupId === null) {
        groupId = null
      } else if (isValidProjectGroupId(raw.groupId) && !CONTROL_OR_SURROGATE.test(raw.groupId)) {
        groupId = raw.groupId
      } else {
        throw new PreviewError('invalid_request')
      }
    }
    await this.verifyActive(target)
    if (beforeTarget) {
      await this.verifyActive(beforeTarget)
    }
    if (typeof groupId === 'string') {
      const existing = await this.readGroups()
      if (!existing.some((group) => group.id === groupId)) {
        throw new PreviewError('not_found')
      }
    }
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    if (beforeTarget && this.ctx.projectForPin(beforeTarget.handle) !== beforeTarget.row) {
      throw new PreviewError('conflict')
    }
    await this.ctx.port.request('projects.move', {
      path: target.path,
      before: beforeTarget ? beforeTarget.path : null,
      ...(groupId !== undefined && { groupId }),
    })
    const snapshot = await this.readSnapshot()
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    const moved = snapshot.projects.find((entry) =>
      sameProjectPath(entry.path, target.path, this.hostPlatform),
    )
    if (!moved) throw new PreviewError('conflict')
    if (groupId !== undefined && (moved.groupId ?? null) !== groupId) {
      throw new PreviewError('conflict')
    }
    return { action: 'move', ...snapshot }
  }

  private async handleUpdate(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'name', 'groupId'])
    if (raw.name === undefined && raw.groupId === undefined) {
      throw new PreviewError('invalid_request')
    }
    const target = this.authorize(raw.handle)
    const name = raw.name === undefined ? undefined : validateProjectNameInput(raw.name)
    let groupId: string | null | undefined
    if (raw.groupId !== undefined) {
      if (raw.groupId === null) {
        groupId = null
      } else if (isValidProjectGroupId(raw.groupId) && !CONTROL_OR_SURROGATE.test(raw.groupId)) {
        groupId = raw.groupId
      } else {
        throw new PreviewError('invalid_request')
      }
    }
    await this.verifyActive(target)
    if (typeof groupId === 'string') {
      const existing = await this.readGroups()
      if (!existing.some((group) => group.id === groupId)) {
        throw new PreviewError('not_found')
      }
    }
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    const updated = await this.ctx.port.request('projects.update', {
      path: target.path,
      ...(name !== undefined && { name }),
      ...(groupId !== undefined && { groupId }),
    })
    if (
      !updated ||
      typeof updated !== 'object' ||
      !sameProjectPath(updated.path, target.path, this.hostPlatform) ||
      updated.archivedAt != null ||
      typeof updated.name !== 'string'
    ) {
      throw new PreviewError('conflict')
    }
    const snapshot = await this.readSnapshot()
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    const confirmed = snapshot.projects.find((entry) =>
      sameProjectPath(entry.path, target.path, this.hostPlatform),
    )
    if (!confirmed || confirmed.name !== updated.name) {
      throw new PreviewError('conflict')
    }
    if (groupId !== undefined && (confirmed.groupId ?? null) !== groupId) {
      throw new PreviewError('conflict')
    }
    target.row.name = confirmed.name
    return { action: 'update', project: liveProject(target.row), ...snapshot }
  }

  private async handleSetSessionSort(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'target', 'handle', 'sort'])
    const scope = raw.target
    const sort = raw.sort
    if (scope === 'project') {
      if (!isSessionSortMode(sort)) throw new PreviewError('invalid_request')
      const target = this.authorize(raw.handle)
      await this.verifyActive(target)
      if (this.ctx.projectForPin(target.handle) !== target.row) {
        throw new PreviewError('conflict')
      }
      await this.ctx.port.request('projects.setSessionSort', { path: target.path, sort })
      const snapshot = await this.readSnapshot()
      if (this.ctx.projectForPin(target.handle) !== target.row) {
        throw new PreviewError('conflict')
      }
      const confirmed = snapshot.projects.find((entry) =>
        sameProjectPath(entry.path, target.path, this.hostPlatform),
      )
      if (!confirmed || (confirmed.sessionSort ?? 'activity') !== sort) {
        throw new PreviewError('conflict')
      }
      return { action: 'setSessionSort', ...snapshot }
    }
    if (scope === 'noProject') {
      if (raw.handle !== undefined || !isSessionSortMode(sort)) {
        throw new PreviewError('invalid_request')
      }
      await this.ctx.port.request('projects.setSessionSort', { path: null, sort })
      const snapshot = await this.readSnapshot()
      if ((snapshot.noProject.sessionSort ?? 'activity') !== sort) {
        throw new PreviewError('conflict')
      }
      return { action: 'setSessionSort', ...snapshot }
    }
    if (scope === 'pinned') {
      if (raw.handle !== undefined || !isPinnedSessionSortMode(sort)) {
        throw new PreviewError('invalid_request')
      }
      await this.ctx.port.request('projects.setSessionSort', { pinned: true, sort })
      const snapshot = await this.readSnapshot()
      if ((snapshot.noProject.pinnedSessionSort ?? 'pin') !== sort) {
        throw new PreviewError('conflict')
      }
      return { action: 'setSessionSort', ...snapshot }
    }
    throw new PreviewError('invalid_request')
  }

  private async handleSetPinnedOrder(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handles'])
    const rawHandles = raw.handles
    if (
      !Array.isArray(rawHandles) ||
      rawHandles.length === 0 ||
      rawHandles.length > MAX_PINNED_PROJECT_ORDER
    ) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<string>()
    const resolved: Array<
      { kind: 'noProject' } | { kind: 'project'; handle: string; row: ListedProject; path: string }
    > = []
    for (const item of rawHandles) {
      if (item === PINNED_NO_PROJECT_KEY) {
        if (seen.has(item)) throw new PreviewError('invalid_request')
        seen.add(item)
        resolved.push({ kind: 'noProject' })
      } else {
        const target = this.authorize(item)
        const key = projectKey(target.path, this.hostPlatform)
        if (seen.has(key)) throw new PreviewError('invalid_request')
        seen.add(key)
        resolved.push({ kind: 'project', ...target })
      }
    }
    const seqBefore = this.eventSeq
    const currentList = await this.ctx.port.request('projects.list', undefined)
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.eventSeq !== seqBefore) throw new PreviewError('conflict')
    const order: string[] = []
    for (const entry of resolved) {
      if (entry.kind === 'noProject') {
        order.push(PINNED_NO_PROJECT_KEY)
      } else {
        if (this.ctx.projectForPin(entry.handle) !== entry.row) {
          throw new PreviewError('conflict')
        }
        const current = activeProject(currentList, entry.path, this.hostPlatform)
        if (!current) throw new PreviewError('project_unavailable')
        if (current.pinnedAt == null) throw new PreviewError('conflict')
        order.push(current.path)
      }
    }
    await this.ctx.port.request('projects.setPinnedOrder', { order })
    const snapshot = await this.readSnapshot()
    return { action: 'setPinnedOrder', ...snapshot }
  }

  private async handleRescan(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    await this.verifyActive(target)
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    const rescanned = await this.ctx.port.request('projects.rescan', { path: target.path })
    if (
      !rescanned ||
      typeof rescanned !== 'object' ||
      !sameProjectPath(rescanned.path, target.path, this.hostPlatform) ||
      rescanned.archivedAt != null ||
      typeof rescanned.missing !== 'boolean'
    ) {
      throw new PreviewError('conflict')
    }
    if (this.closed || this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    target.row.missing = rescanned.missing
    if (rescanned.repositories !== undefined) {
      target.row.repositories = rescanned.repositories
    }
    const snapshot = await this.readSnapshot()
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    return { action: 'rescan', project: liveProject(target.row), ...snapshot }
  }

  private async handleArchive(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const dir = this.ctx.projectDirectory
    const isBusy = this.ctx.projectBusy
    if (!dir || !isBusy) {
      throw new PreviewError('operation_restricted')
    }
    const target = this.authorize(raw.handle)
    if (isBusy(target.path)) throw new PreviewError('session_busy')
    const current = await this.verifyActive(target)
    const folders = current.folders?.length ? current.folders : [current.path]
    if (folders.some((folder) => isBusy(folder))) {
      throw new PreviewError('session_busy')
    }
    const sessions = await this.ctx.port.request('sessions.list', { excludeArchived: true })
    if (this.closed) throw new PreviewError('operation_restricted')
    const ownSessions = sessions.filter(
      (s) =>
        s.archivedAt == null &&
        !s.scratch &&
        folders.some((folder) => sameProjectPath(s.projectPath, folder, this.hostPlatform)),
    )
    if (
      ownSessions.some(
        (s) =>
          s.status === 'starting' ||
          s.status === 'running' ||
          s.status === 'awaiting_permission' ||
          s.permissionCount > 0 ||
          hasActiveBackgroundWork(s) ||
          s.workPending === true,
      )
    ) {
      throw new PreviewError('session_busy')
    }
    if (ownSessions.length > 0) {
      const work = await this.ctx.port.request('sessions.runningWork', {
        sessionIds: ownSessions.map((s) => s.id),
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      if (work.sessions.length > 0) throw new PreviewError('session_busy')
    }
    if (
      this.ctx.projectForPin(target.handle) !== target.row ||
      folders.some((folder) => isBusy(folder))
    ) {
      throw new PreviewError('conflict')
    }
    const archived = await this.ctx.port.request('projects.archive', { path: current.path })
    if (
      !archived ||
      typeof archived !== 'object' ||
      !sameProjectPath(archived.path, current.path, this.hostPlatform) ||
      !validNonNegInt(archived.archivedAt)
    ) {
      throw new PreviewError('conflict')
    }
    dir.revoke(current.path)
    const snapshot = await this.readSnapshot()
    if (
      snapshot.projects.some((p) => sameProjectPath(p.path, current.path, this.hostPlatform)) ||
      !snapshot.archivedProjects.some((p) =>
        sameProjectPath(p.path, current.path, this.hostPlatform),
      )
    ) {
      throw new PreviewError('conflict')
    }
    return { action: 'archive', archivedPath: current.path, ...snapshot }
  }

  private async handleUnarchive(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const dir = this.ctx.projectDirectory
    if (!dir) {
      throw new PreviewError('operation_restricted')
    }
    if (!validHandle(raw.handle)) throw new PreviewError('invalid_request')
    const entry = dir.forUnarchive(raw.handle)
    if (!entry) throw new PreviewError('project_unavailable')
    const targetPath = projectPath(entry.path, this.hostPlatform)
    const seqBefore = this.eventSeq
    const beforeList = await this.ctx.port.request('projects.list', undefined)
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.eventSeq !== seqBefore) throw new PreviewError('conflict')
    if (dir.forUnarchive(raw.handle) !== entry) throw new PreviewError('conflict')
    const before = archivedProject(beforeList, targetPath, this.hostPlatform)
    if (!before || before.archivedAt !== entry.archivedAt) {
      throw new PreviewError('project_unavailable')
    }
    const restored = await this.ctx.port.request('projects.unarchive', { path: before.path })
    if (
      !restored ||
      typeof restored !== 'object' ||
      !sameProjectPath(restored.path, before.path, this.hostPlatform) ||
      restored.archivedAt != null
    ) {
      throw new PreviewError('conflict')
    }
    const afterList = await this.ctx.port.request('projects.list', undefined)
    if (this.closed) throw new PreviewError('operation_restricted')
    const confirmed = activeProject(afterList, before.path, this.hostPlatform)
    if (!confirmed) throw new PreviewError('conflict')
    const tracked = dir.track(confirmed)
    const snapshot = await this.readSnapshot()
    if (
      !snapshot.projects.some((p) => sameProjectPath(p.path, confirmed.path, this.hostPlatform))
    ) {
      throw new PreviewError('conflict')
    }
    return { action: 'unarchive', project: liveProject(tracked), ...snapshot }
  }

  private async handleBrowseRoots(raw: Record<string, unknown>): Promise<unknown> {
    if (!this.isRemote) throw new PreviewError('operation_restricted')
    checkFields(raw, ['action'])
    const response = await this.ctx.port.request('fs.roots', undefined)
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!response || typeof response !== 'object' || !Array.isArray(response.roots)) {
      throw new PreviewError('request_failed')
    }
    this.clearBrowse()
    const seen = new Map<string, string>()
    const roots: Array<{ handle: string; label: string; path: string; kind: string }> = []
    for (const entry of response.roots) {
      if (roots.length >= MAX_BROWSE_ROOTS) break
      if (!entry || typeof entry !== 'object') continue
      let targetPath: string
      try {
        targetPath = projectPath(entry.path, this.hostPlatform)
      } catch {
        continue
      }
      const key = projectKey(targetPath, this.hostPlatform)
      if (seen.has(key)) continue
      const kind =
        typeof entry.kind === 'string' && ALLOWED_ROOT_KINDS.has(entry.kind) ? entry.kind : 'root'
      const label = sanitizeBrowseLabel(entry.label, targetPath)
      const handle = randomUUID()
      seen.set(key, handle)
      this.browseRoots.set(handle, { path: targetPath, name: label })
      roots.push({ handle, label, path: targetPath, kind })
    }
    let homeHandle: string | null = null
    if (typeof response.home === 'string' && response.home.length > 0) {
      try {
        const homePath = projectPath(response.home, this.hostPlatform)
        const key = projectKey(homePath, this.hostPlatform)
        const existing = seen.get(key)
        if (existing) {
          homeHandle = existing
        } else if (roots.length < MAX_BROWSE_ROOTS) {
          const handle = randomUUID()
          const label = sanitizeBrowseLabel('Home', homePath)
          seen.set(key, handle)
          this.browseRoots.set(handle, { path: homePath, name: label })
          roots.unshift({ handle, label, path: homePath, kind: 'home' })
          homeHandle = handle
        }
      } catch {
        homeHandle = null
      }
    }
    if (!homeHandle && roots.length > 0) {
      homeHandle = roots[0]!.handle
    }
    return { action: 'browseRoots', roots, homeHandle }
  }

  private async handleBrowseDir(raw: Record<string, unknown>): Promise<unknown> {
    if (!this.isRemote) throw new PreviewError('operation_restricted')
    checkFields(raw, ['action', 'handle'])
    if (!validHandle(raw.handle)) throw new PreviewError('invalid_request')
    const target = this.lookupBrowseHandle(raw.handle)
    if (!target) throw new PreviewError('project_unavailable')
    const response = await this.ctx.port.request('fs.listDir', {
      path: target.path,
      includeHidden: false,
      limit: MAX_BROWSE_DIRS,
    })
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!response || typeof response !== 'object' || !Array.isArray(response.entries)) {
      throw new PreviewError('request_failed')
    }
    const currentPath = projectPath(response.path, this.hostPlatform)
    let parent: { handle: string; path: string } | null = null
    if (typeof response.parent === 'string' && response.parent.length > 0) {
      try {
        const parentPath = projectPath(response.parent, this.hostPlatform)
        if (!sameProjectPath(parentPath, currentPath, this.hostPlatform)) {
          const handle = randomUUID()
          parent = { handle, path: parentPath }
        }
      } catch {
        parent = null
      }
    }

    const currentHandle = randomUUID()
    const nextEntries = new Map<string, BrowseTarget>()
    const seen = new Set<string>()
    const entries: Array<{ handle: string; name: string; path: string }> = []
    let truncated = response.truncated === true

    for (const item of response.entries) {
      if (!item || typeof item !== 'object') continue
      // Only expose readable directories; never files or symlinks.
      if (item.kind !== 'dir' || item.readable === false) continue
      if (!validBrowseDirName(item.name)) continue
      let entryPath: string
      try {
        entryPath = projectPath(item.path, this.hostPlatform)
      } catch {
        continue
      }
      const key = projectKey(entryPath, this.hostPlatform)
      if (seen.has(key)) continue
      if (entries.length >= MAX_BROWSE_DIRS) {
        truncated = true
        break
      }
      seen.add(key)
      const handle = randomUUID()
      nextEntries.set(handle, { path: entryPath, name: item.name })
      entries.push({ handle, name: item.name, path: entryPath })
    }

    this.browseEntries.clear()
    for (const [handle, entry] of nextEntries) {
      this.browseEntries.set(handle, entry)
    }
    this.browseCurrent = { handle: currentHandle, path: currentPath, name: target.name }
    this.browseParent = parent
      ? { handle: parent.handle, path: parent.path, name: parent.path }
      : undefined

    return {
      action: 'browseDir',
      current: { handle: currentHandle, path: currentPath },
      parent,
      entries,
      truncated,
    }
  }

  private async handleChooseFolder(raw: Record<string, unknown>): Promise<unknown> {
    if (!this.isRemote) throw new PreviewError('operation_restricted')
    const dir = this.ctx.projectDirectory
    if (!dir) throw new PreviewError('operation_restricted')
    checkFields(raw, ['action', 'handle'])
    if (!validHandle(raw.handle)) throw new PreviewError('invalid_request')
    const target = this.lookupBrowseHandle(raw.handle)
    if (!target) throw new PreviewError('project_unavailable')
    const added = await this.ctx.port.request('projects.add', { path: target.path })
    if (this.closed) throw new PreviewError('operation_restricted')
    if (
      !added ||
      typeof added !== 'object' ||
      added.archivedAt != null ||
      !sameProjectPath(added.path, target.path, this.hostPlatform)
    ) {
      throw new PreviewError('conflict')
    }
    const tracked = dir.track(added)
    this.clearBrowse()
    return { action: 'chooseFolder', project: liveProject(tracked) }
  }
}
