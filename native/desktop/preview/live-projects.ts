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
  type ProjectDeepScanProgress,
  type ProjectGroup,
  type SessionSortMode,
} from '@shared/agent-host'
import { normalizeFolderName, validateFolderName } from '@shared/folder-name'
import {
  DEFAULT_BRANCH_TEMPLATE,
  normalizeProjectNewSessionWorkspace,
  type ProjectNewSessionWorkspace,
  type ProjectWorktreeSettings,
} from '@shared/git'
import { skillTitle, specRuns, type MarketServer, type MarketSkill } from '@shared/marketplace'
import { buildProjectSkillSummary, toggleSkillForProject } from '@shared/project-skill-view'
import { pluginItem } from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import {
  buildProjectMcpSummary,
  toggleServerForProject,
  type ProjectManagedMcpScope,
} from '@shared/project-mcp-view'
import type { HostToMain } from '@shared/host-control'
import type {
  ProjectFolderChange,
  ProjectFolderChangeResult,
  ProjectFolderCheck,
  ProjectFolderMove,
  ProjectMoveCounts,
  ProjectMoveRefusal,
  ProjectMoveWait,
  ProjectOpenCheck,
} from '@shared/project-move'
import { isProjectMoves, newMoves } from '@shared/project-move'
import { marketplaceAfter } from '../../../src/agent-host/project-move/settings'
import type { PathPlaces, PathVolume } from '@shared/remote/host-admin'
import { applyListEdit, type ListEdit } from '@shared/settings'
import {
  mergeSettings,
  SettingsError,
  validateSettingsPatch,
} from '../../../src/host-services/settings-schema'
import {
  isValidProjectGroupId,
  MAX_PROJECT_GROUPS,
  validateProjectGroupName,
} from '@shared/project-groups'
import {
  extractSingleProjectEmoji,
  PROJECT_ICON_COLORS,
  PROJECT_ICON_IMAGE_DATA_URL_MAX_CHARS,
  PROJECT_ICON_NAMES,
  PROJECT_ICON_SOURCE_MIME_TYPES,
  type DetectedProjectIcon,
  type ProjectIcon,
  type ProjectIconColor,
  type ProjectIconName,
  type ProjectIconSourceMimeType,
} from '@shared/project-icon'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import type { RemoteMarketAdmin } from './live-market-servers'
import type { LiveEditors } from './live-editors'
import { validateLocalActionPath } from './live-file-actions'
import { liveProject, projectPath } from './live-protocol'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

type ListedProject = Project & { handle?: string }

const PROJECT_NAME_MAX = 200
const CONTROL_OR_SURROGATE = /[\p{Cc}\ud800-\udfff]/u
const BIDI_OR_CONTROL = /[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu
const MAX_BROWSE_ROOTS = 32
const MAX_BROWSE_DIRS = 200
const MAX_BROWSE_LABEL_CHARS = 128
const MAX_PATH_CHARS = 4096
const MAX_PROJECT_FOLDERS = 64
const MAX_IGNORED_REPOS = 128
const MAX_DETECTED_ICONS = 32
const MAX_DECLARED_MCP = 64
const MAX_PROJECT_SKILLS = 512
const MAX_WORKTREE_COPY = 128
const MAX_WORKTREE_SETUP_CHARS = 8_000
const MAX_BRANCH_TEMPLATE_CHARS = 200
const MAX_SESSION_ORDER = 500
const MAX_SESSION_ORDER_ID_CHARS = 200
const MAX_SCAN_ID_CHARS = 128
const MAX_DRIVES = 32
const MAX_VOLUMES = 64
const ALLOWED_ROOT_KINDS: ReadonlySet<string> = new Set([
  'home',
  'desktop',
  'downloads',
  'documents',
  'drive',
  'root',
])
const ICON_NAME_SET: ReadonlySet<string> = new Set(PROJECT_ICON_NAMES)
const ICON_COLOR_SET: ReadonlySet<string> = new Set(PROJECT_ICON_COLORS)
const ICON_SOURCE_MIME_SET: ReadonlySet<string> = new Set(PROJECT_ICON_SOURCE_MIME_TYPES)
const SAFE_IMAGE_CACHE_FILE_RE = /^[a-f0-9]{8,64}\.(?:png|webp|svg)$/i
const SAFE_DATA_IMAGE_RE = /^data:image\/(?:png|webp|svg\+xml|x-icon|vnd\.microsoft\.icon);base64,/i
const UNKNOWN_METHOD_RE = /unknown method/i
const NO_MCP_EDITS_RE = /unknown setting|mcpEdit|invalid/i
const MAX_MCP_SERVER_ID_CHARS = 200
const redactBrowseText = createRedactor()

export interface SafeProjectGroup {
  id: string
  name: string
  order: number
}

export interface SafeProjectRepository {
  path: string
  name: string
  source: 'root' | 'discovered' | 'added'
  git: boolean
  missing?: true
}

export interface SafeSuggestedFolder {
  path: string
  name: string
}

export interface SafeProjectMeta {
  path: string
  name: string
  customName?: true
  missing: boolean
  pinnedAt?: number | null
  groupId?: string
  sessionSort?: SessionSortMode
  sessionOrder?: string[]
  order?: number | null
  lastActivityAt?: number
  icon?: ProjectIcon
  folders?: string[]
  missingFolders?: string[]
  repositories?: SafeProjectRepository[]
  ignoreRepositories?: string[]
  suggestedFolders?: SafeSuggestedFolder[]
  worktreeDefault?: 'local' | 'worktree'
  worktreeRepositories?: 'all' | string[]
  botsOnCurrentBranch?: true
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
  sessionOrder?: string[]
  pinnedSessionSort?: PinnedSessionSortMode
  pinnedSessionOrder?: string[]
  pinnedProjectOrder?: string[]
}

export interface SafeWorktreeSettings {
  branchTemplate: string
  copy: string[]
  setup: string | null
  waitForSetup: boolean
  repositories?: 'all' | string[]
  defaultWorkspace: ProjectNewSessionWorkspace
  botsOnCurrentBranch?: boolean
}

export interface SafeDeclaredMcpServer {
  name: string
  target: string
  files: string[]
  filePath: string
  consent: 'allowed' | 'skipped' | 'pending'
}

export interface SafeProjectMcpOverview {
  folder: string
  declared: SafeDeclaredMcpServer[]
  consentStatus: 'allowed' | 'skipped' | 'mixed' | null
  unsupported?: true
}

export interface SafeProjectManagedMcpServer {
  id: string
  name: string
  title?: string
  endpoint?: string
  active: boolean
  scope: ProjectManagedMcpScope
  canToggle: boolean
  pluginDisabled: boolean
}

export interface HostFolderChangeStatus {
  renewing: boolean
  slowStart: boolean
  stuck: string | null
}

const MAX_FOLDER_CHANGE_ERROR_CHARS = 2000
const MAX_FOLDER_CHANGE_WAIT_ITEMS = 64
const MAX_FOLDER_CHANGE_WORKTREES = 128
const MAX_FOLDER_CHANGE_AGENTS = 64

function sanitizeFolderChangeError(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const cleaned = value
    .replace(BIDI_OR_CONTROL, (ch) => (ch === '\n' ? '\n' : ' '))
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .trim()
  if (!cleaned) return null
  const redacted = redactBrowseText(cleaned)
  const chars = Array.from(redacted)
  return chars.length <= MAX_FOLDER_CHANGE_ERROR_CHARS
    ? redacted
    : chars.slice(0, MAX_FOLDER_CHANGE_ERROR_CHARS).join('')
}

export class HostFolderChangeChannel {
  private state: HostFolderChangeStatus = { renewing: false, slowStart: false, stuck: null }
  private readonly listeners = new Set<(status: HostFolderChangeStatus) => void>()

  status(): HostFolderChangeStatus {
    return { ...this.state }
  }

  setSlowStart(slowStart: boolean): void {
    if (this.state.slowStart === slowStart) return
    this.state = { ...this.state, slowStart }
    this.notify()
  }

  setRenewing(renewing: boolean): void {
    if (this.state.renewing === renewing && (!renewing || this.state.stuck === null)) return
    this.state = {
      ...this.state,
      renewing,
      ...(renewing ? { stuck: null } : {}),
    }
    this.notify()
  }

  setStuck(message: string | null): void {
    const clean = sanitizeFolderChangeError(message)
    if (this.state.stuck === clean && !this.state.renewing && !this.state.slowStart) return
    this.state = { renewing: false, slowStart: false, stuck: clean }
    this.notify()
  }

  setReady(): void {
    if (!this.state.renewing && !this.state.slowStart && this.state.stuck === null) return
    this.state = { renewing: false, slowStart: false, stuck: null }
    this.notify()
  }

  subscribe(listener: (status: HostFolderChangeStatus) => void): () => void {
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  private notify(): void {
    const snap = this.status()
    for (const listener of [...this.listeners]) {
      try {
        listener(snap)
      } catch {
        // Never allow a UI listener failure to interrupt host renewal.
      }
    }
  }
}

const folderChangeChannels = new Map<string, HostFolderChangeChannel>()

export function registerHostFolderChangeChannel(
  profile: string,
  channel = new HostFolderChangeChannel(),
): HostFolderChangeChannel {
  folderChangeChannels.set(projectKey(profile), channel)
  return channel
}

export function getHostFolderChangeChannel(profile: string): HostFolderChangeChannel | undefined {
  return folderChangeChannels.get(projectKey(profile))
}

export function unregisterHostFolderChangeChannel(
  profile: string,
  channel?: HostFolderChangeChannel,
): void {
  const key = projectKey(profile)
  if (!channel || folderChangeChannels.get(key) === channel) {
    folderChangeChannels.delete(key)
  }
}

export interface FolderMoveSettingsTarget extends Pick<LiveSettings, 'mutate'> {
  followMoves?(moves: readonly ProjectFolderMove[], targetPlatform: Platform): void | Promise<void>
}

export async function applyProjectMovesToSettings(
  settings: FolderMoveSettingsTarget,
  moves: readonly ProjectFolderMove[],
  targetPlatform: Platform = platform,
): Promise<void> {
  if (moves.length === 0) return
  if (typeof settings.followMoves === 'function') {
    await settings.followMoves(moves, targetPlatform)
    return
  }
  await settings.mutate((current) => {
    const followed = current.projectMoves ?? []
    const fresh = newMoves(moves, followed)
    if (fresh.length === 0) return current
    return {
      ...current,
      projectMoves: [...followed, ...fresh.map(({ id }) => id)],
      marketplace: marketplaceAfter(current.marketplace, fresh, targetPlatform),
    }
  })
}

export interface FolderMoveRemoteTarget {
  knownHosts(): ReadonlyArray<{ id: string; connection: { state: string } }>
  port(hostId: string): {
    request(method: 'projects.followMoves', params: { moves: ProjectFolderMove[] }): Promise<void>
  }
}

export async function forwardProjectMovesToRemotes(
  remoteHub: FolderMoveRemoteTarget | undefined,
  moves: readonly ProjectFolderMove[],
): Promise<void> {
  if (!remoteHub || moves.length === 0) return
  const payload = { moves: [...moves] }
  const online = remoteHub
    .knownHosts()
    .filter((status) => status.connection.state === 'online')
    .map((status) => status.id)
  await Promise.allSettled(
    online.map((hostId) =>
      Promise.resolve()
        .then(() => remoteHub.port(hostId).request('projects.followMoves', payload))
        .catch(() => {}),
    ),
  )
}

export interface FolderChangeHostCoordinator {
  handleEarly(message: HostToMain): boolean
  onSettingsBound(): Promise<void>
  resetForRenewal(): void
  takePendingRenewal(): boolean
}

export function createFolderChangeHostCoordinator(deps: {
  channel: HostFolderChangeChannel
  applyMoves(moves: readonly ProjectFolderMove[]): Promise<void>
  isClosing(): boolean
  onApplyError?(error: unknown): void
}): FolderChangeHostCoordinator {
  const bufferedMoves = new Map<string, ProjectFolderMove>()
  let settingsBound = false
  let renewingRequested = false
  let flushing: Promise<void> | undefined

  const flush = async (): Promise<void> => {
    if (!settingsBound || deps.isClosing() || bufferedMoves.size === 0) return
    const batch = [...bufferedMoves.values()]
    bufferedMoves.clear()
    try {
      await deps.applyMoves(batch)
    } catch (error) {
      deps.onApplyError?.(error)
    }
  }

  const scheduleFlush = (): Promise<void> => {
    const next = (flushing ?? Promise.resolve()).then(() => flush())
    flushing = next.finally(() => {
      if (flushing === next) flushing = undefined
    })
    return next
  }

  return {
    handleEarly(message) {
      if (message.type === 'host:slow-start') {
        if (!deps.isClosing()) deps.channel.setSlowStart(true)
        return true
      }
      if (message.type === 'host:stuck') {
        if (!deps.isClosing()) deps.channel.setStuck(message.message)
        return true
      }
      if (message.type === 'host:project-moves') {
        if (!deps.isClosing() && isProjectMoves(message.moves)) {
          for (const move of message.moves) bufferedMoves.set(move.id, move)
          if (settingsBound) void scheduleFlush()
        }
        return true
      }
      if (message.type === 'host:renewing') {
        if (!deps.isClosing()) {
          renewingRequested = true
          deps.channel.setRenewing(true)
        }
        return true
      }
      return false
    },
    async onSettingsBound() {
      settingsBound = true
      await scheduleFlush()
    },
    resetForRenewal() {
      settingsBound = false
    },
    takePendingRenewal() {
      const pending = renewingRequested
      renewingRequested = false
      return pending
    },
  }
}

export interface ProjectsServiceOptions {
  settings?: Pick<LiveSettings, 'snapshot' | 'mutate'>
  remoteAdmin?: Pick<RemoteMarketAdmin, 'getSettings' | 'updateSettings'>
  folderChangeChannel?: HostFolderChangeChannel
  editors?: Pick<LiveEditors, 'list' | 'open' | 'chooseApp'>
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

function errorCodeOf(error: unknown): string | null {
  if (error instanceof PortRequestError) return error.code
  if (error && typeof error === 'object' && 'code' in error) {
    const code = (error as { code?: unknown }).code
    return typeof code === 'string' ? code : null
  }
  return null
}

function isUnknownMethodError(error: unknown): boolean {
  const code = errorCodeOf(error)
  if (code === 'unknown_method' || code === 'not_implemented') return true
  return error instanceof Error && UNKNOWN_METHOD_RE.test(error.message)
}

function mapHostError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  const code = errorCodeOf(error)
  if (code === 'conflict') return new PreviewError('conflict')
  if (code === 'forbidden') return new PreviewError('operation_restricted')
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function isCompletablePath(value: string, targetPlatform: Platform): boolean {
  if (!value || value.length > MAX_PATH_CHARS || value.includes('\0')) return false
  if (
    value === '~' ||
    value.startsWith('~/') ||
    (targetPlatform === 'win32' && value.startsWith('~\\'))
  ) {
    return true
  }
  return isAbsolutePath(value, targetPlatform)
}

function isSafeRelativeRepoPath(value: unknown): value is string {
  if (typeof value !== 'string') return false
  const trimmed = value.trim()
  if (
    trimmed.length === 0 ||
    trimmed.length > 512 ||
    trimmed.includes('\0') ||
    CONTROL_OR_SURROGATE.test(trimmed) ||
    trimmed.startsWith('/') ||
    trimmed.startsWith('\\') ||
    /^[A-Za-z]:/.test(trimmed)
  ) {
    return false
  }
  const segments = trimmed.replaceAll('\\', '/').split('/')
  return !segments.some((seg) => seg === '' || seg === '.' || seg === '..')
}

function sanitizeIcon(raw: unknown): ProjectIcon | undefined {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return undefined
  const record = raw as Record<string, unknown>
  if (record.kind === 'icon') {
    if (typeof record.value !== 'string' || !ICON_NAME_SET.has(record.value)) return undefined
    const color =
      typeof record.color === 'string' && ICON_COLOR_SET.has(record.color)
        ? (record.color as ProjectIconColor)
        : undefined
    return {
      kind: 'icon',
      value: record.value as ProjectIconName,
      ...(color !== undefined ? { color } : {}),
    }
  }
  if (record.kind === 'emoji') {
    if (typeof record.value !== 'string') return undefined
    const emoji = extractSingleProjectEmoji(record.value)
    if (!emoji) return undefined
    return { kind: 'emoji', value: emoji }
  }
  if (record.kind === 'image') {
    const dataUrl =
      typeof record.dataUrl === 'string' &&
      record.dataUrl.length <= PROJECT_ICON_IMAGE_DATA_URL_MAX_CHARS &&
      SAFE_DATA_IMAGE_RE.test(record.dataUrl)
        ? record.dataUrl
        : undefined
    const validFile =
      typeof record.value === 'string' && SAFE_IMAGE_CACHE_FILE_RE.test(record.value)
    const emptyForUpload = record.value === '' && dataUrl !== undefined
    if (!validFile && !emptyForUpload) {
      return undefined
    }
    return {
      kind: 'image',
      value: validFile ? (record.value as string) : '',
      ...(dataUrl !== undefined ? { dataUrl } : {}),
    }
  }
  return undefined
}

function validateIconInput(raw: unknown): ProjectIcon | null {
  if (raw === null) return null
  const sanitized = sanitizeIcon(raw)
  if (!sanitized) throw new PreviewError('invalid_request')
  return sanitized
}

function sanitizeWorktreeSettings(raw: unknown): SafeWorktreeSettings {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const record = raw as Record<string, unknown>
  const branchTemplate =
    typeof record.branchTemplate === 'string' &&
    record.branchTemplate.trim().length > 0 &&
    record.branchTemplate.length <= MAX_BRANCH_TEMPLATE_CHARS
      ? record.branchTemplate.trim()
      : DEFAULT_BRANCH_TEMPLATE
  const copy = Array.isArray(record.copy)
    ? record.copy
        .filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
        .slice(0, MAX_WORKTREE_COPY)
        .map((item) => item.trim())
    : []
  const setup =
    typeof record.setup === 'string' && record.setup.trim().length > 0
      ? record.setup.slice(0, MAX_WORKTREE_SETUP_CHARS)
      : null
  const waitForSetup = typeof record.waitForSetup === 'boolean' ? record.waitForSetup : true
  const defaultWorkspace = normalizeProjectNewSessionWorkspace(record.defaultWorkspace)
  let repositories: 'all' | string[] | undefined
  if (record.repositories === 'all') {
    repositories = 'all'
  } else if (Array.isArray(record.repositories)) {
    repositories = record.repositories.filter(
      (item): item is string => typeof item === 'string' && item.length > 0,
    )
  }
  const botsOnCurrentBranch =
    typeof record.botsOnCurrentBranch === 'boolean' ? record.botsOnCurrentBranch : undefined
  return {
    branchTemplate,
    copy,
    setup,
    waitForSetup,
    ...(repositories !== undefined ? { repositories } : {}),
    defaultWorkspace,
    ...(botsOnCurrentBranch !== undefined ? { botsOnCurrentBranch } : {}),
  }
}

function validateWorktreeSettingsChanges(
  raw: unknown,
  targetPlatform: Platform,
): Partial<ProjectWorktreeSettings> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('invalid_request')
  }
  const obj = raw as Record<string, unknown>
  checkFields(obj, [
    'branchTemplate',
    'copy',
    'setup',
    'waitForSetup',
    'repositories',
    'defaultWorkspace',
    'botsOnCurrentBranch',
  ])
  const changes: Partial<ProjectWorktreeSettings> = {}
  if (obj.branchTemplate !== undefined) {
    if (
      typeof obj.branchTemplate !== 'string' ||
      obj.branchTemplate.includes('\0') ||
      CONTROL_OR_SURROGATE.test(obj.branchTemplate) ||
      obj.branchTemplate.trim().length === 0 ||
      obj.branchTemplate.trim().length > MAX_BRANCH_TEMPLATE_CHARS
    ) {
      throw new PreviewError('invalid_request')
    }
    changes.branchTemplate = obj.branchTemplate.trim()
  }
  if (obj.copy !== undefined) {
    if (!Array.isArray(obj.copy) || obj.copy.length > MAX_WORKTREE_COPY) {
      throw new PreviewError('invalid_request')
    }
    const copy: string[] = []
    const seen = new Set<string>()
    for (const entry of obj.copy) {
      if (
        typeof entry !== 'string' ||
        entry.includes('\0') ||
        CONTROL_OR_SURROGATE.test(entry) ||
        entry.trim().length === 0 ||
        entry.trim().length > 512
      ) {
        throw new PreviewError('invalid_request')
      }
      const trimmed = entry.trim()
      if (!seen.has(trimmed)) {
        seen.add(trimmed)
        copy.push(trimmed)
      }
    }
    changes.copy = copy
  }
  if (obj.setup !== undefined) {
    if (obj.setup === null) {
      changes.setup = null
    } else if (
      typeof obj.setup === 'string' &&
      !obj.setup.includes('\0') &&
      obj.setup.length <= MAX_WORKTREE_SETUP_CHARS
    ) {
      const trimmed = obj.setup.trim()
      changes.setup = trimmed.length > 0 ? trimmed : null
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  if (obj.waitForSetup !== undefined) {
    if (typeof obj.waitForSetup !== 'boolean') throw new PreviewError('invalid_request')
    changes.waitForSetup = obj.waitForSetup
  }
  if (obj.defaultWorkspace !== undefined) {
    if (
      obj.defaultWorkspace !== 'inherit' &&
      obj.defaultWorkspace !== 'local' &&
      obj.defaultWorkspace !== 'worktree'
    ) {
      throw new PreviewError('invalid_request')
    }
    changes.defaultWorkspace = obj.defaultWorkspace
  }
  if (obj.repositories !== undefined) {
    if (obj.repositories === 'all') {
      changes.repositories = 'all'
    } else if (Array.isArray(obj.repositories) && obj.repositories.length <= MAX_PROJECT_FOLDERS) {
      const repos: string[] = []
      for (const item of obj.repositories) {
        if (typeof item !== 'string' || !isAbsolutePath(item, targetPlatform)) {
          throw new PreviewError('invalid_request')
        }
        repos.push(item)
      }
      changes.repositories = repos
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  if (obj.botsOnCurrentBranch !== undefined) {
    if (typeof obj.botsOnCurrentBranch !== 'boolean') throw new PreviewError('invalid_request')
    changes.botsOnCurrentBranch = obj.botsOnCurrentBranch
  }
  if (Object.keys(changes).length === 0) {
    throw new PreviewError('invalid_request')
  }
  return changes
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

function projectMeta(
  raw: Project,
  validGroupIds: ReadonlySet<string>,
  targetPlatform: Platform = platform,
): SafeProjectMeta {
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
  const icon = sanitizeIcon(raw.icon)

  let folders: string[] | undefined
  if (Array.isArray(raw.folders)) {
    const clean = raw.folders.filter(
      (f): f is string =>
        typeof f === 'string' &&
        !f.includes('\0') &&
        !CONTROL_OR_SURROGATE.test(f) &&
        isAbsolutePath(f, targetPlatform),
    )
    if (clean.length > 0) folders = clean.slice(0, MAX_PROJECT_FOLDERS)
  }

  let missingFolders: string[] | undefined
  if (Array.isArray(raw.missingFolders)) {
    const clean = raw.missingFolders.filter(
      (f): f is string =>
        typeof f === 'string' &&
        !f.includes('\0') &&
        !CONTROL_OR_SURROGATE.test(f) &&
        isAbsolutePath(f, targetPlatform),
    )
    if (clean.length > 0) missingFolders = clean.slice(0, MAX_PROJECT_FOLDERS)
  }

  let repositories: SafeProjectRepository[] | undefined
  if (Array.isArray(raw.repositories)) {
    const out: SafeProjectRepository[] = []
    for (const repo of raw.repositories) {
      if (!repo || typeof repo !== 'object') continue
      if (
        typeof repo.path !== 'string' ||
        !isAbsolutePath(repo.path, targetPlatform) ||
        typeof repo.git !== 'boolean'
      ) {
        continue
      }
      const rawSource = (repo as { source?: unknown }).source
      const source: SafeProjectRepository['source'] =
        rawSource === 'discovered' || rawSource === 'added' ? rawSource : 'root'
      const name = sanitizeBrowseLabel(repo.name, path.basename(repo.path) || repo.path)
      out.push({
        path: repo.path,
        name,
        source,
        git: repo.git,
        ...(repo.missing === true ? { missing: true as const } : {}),
      })
    }
    if (out.length > 0) repositories = out
  }

  let ignoreRepositories: string[] | undefined
  if (Array.isArray(raw.ignoreRepositories)) {
    const clean = raw.ignoreRepositories.filter(isSafeRelativeRepoPath)
    if (clean.length > 0) ignoreRepositories = clean.slice(0, MAX_IGNORED_REPOS)
  }

  let suggestedFolders: SafeSuggestedFolder[] | undefined
  if (Array.isArray(raw.suggestedFolders)) {
    const out: SafeSuggestedFolder[] = []
    for (const item of raw.suggestedFolders) {
      if (!item || typeof item !== 'object') continue
      if (typeof item.path !== 'string' || !isAbsolutePath(item.path, targetPlatform)) continue
      out.push({
        path: item.path,
        name: sanitizeBrowseLabel(item.name, path.basename(item.path) || item.path),
      })
    }
    if (out.length > 0) suggestedFolders = out.slice(0, MAX_PROJECT_FOLDERS)
  }

  const worktreeDefault =
    raw.worktreeDefault === 'local' || raw.worktreeDefault === 'worktree'
      ? raw.worktreeDefault
      : undefined
  let worktreeRepositories: 'all' | string[] | undefined
  if (raw.worktreeRepositories === 'all') {
    worktreeRepositories = 'all'
  } else if (Array.isArray(raw.worktreeRepositories)) {
    const clean = raw.worktreeRepositories.filter(
      (f): f is string => typeof f === 'string' && isAbsolutePath(f, targetPlatform),
    )
    if (clean.length > 0) worktreeRepositories = clean
  }
  const botsOnCurrentBranch = raw.botsOnCurrentBranch === true ? (true as const) : undefined

  const sessionOrder = sanitizeSessionOrder(raw.sessionOrder)

  return {
    path: raw.path,
    name: raw.name,
    ...(raw.customName === true && { customName: true as const }),
    missing: raw.missing,
    ...(raw.pinnedAt !== undefined && { pinnedAt: raw.pinnedAt }),
    ...(groupId !== undefined && { groupId }),
    ...(sessionSort !== undefined && { sessionSort }),
    ...(sessionOrder !== undefined && { sessionOrder }),
    ...(order !== undefined && { order }),
    ...(lastActivityAt !== undefined && { lastActivityAt }),
    ...(icon !== undefined && { icon }),
    ...(folders !== undefined && { folders }),
    ...(missingFolders !== undefined && { missingFolders }),
    ...(repositories !== undefined && { repositories }),
    ...(ignoreRepositories !== undefined && { ignoreRepositories }),
    ...(suggestedFolders !== undefined && { suggestedFolders }),
    ...(worktreeDefault !== undefined && { worktreeDefault }),
    ...(worktreeRepositories !== undefined && { worktreeRepositories }),
    ...(botsOnCurrentBranch !== undefined && { botsOnCurrentBranch }),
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
  const sessionOrder = sanitizeSessionOrder(record.sessionOrder)
  const pinnedSessionOrder = sanitizeSessionOrder(record.pinnedSessionOrder)
  return {
    pinnedAt: record.pinnedAt,
    ...(sessionSort !== undefined && { sessionSort }),
    ...(sessionOrder !== undefined && { sessionOrder }),
    ...(pinnedSessionSort !== undefined && { pinnedSessionSort }),
    ...(pinnedSessionOrder !== undefined && { pinnedSessionOrder }),
    ...(pinnedProjectOrder !== undefined && { pinnedProjectOrder }),
  }
}

function sanitizeSessionOrder(raw: unknown): string[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const seen = new Set<string>()
  const out: string[] = []
  for (const entry of raw) {
    if (
      typeof entry !== 'string' ||
      entry.length === 0 ||
      entry.length > MAX_SESSION_ORDER_ID_CHARS ||
      entry.trim() !== entry ||
      /\s/.test(entry) ||
      CONTROL_OR_SURROGATE.test(entry)
    ) {
      continue
    }
    if (!seen.has(entry)) {
      seen.add(entry)
      out.push(entry)
      if (out.length >= MAX_SESSION_ORDER) break
    }
  }
  return out.length > 0 ? out : undefined
}

function parseSessionOrderInput(raw: unknown): string[] | undefined {
  if (raw === undefined) return undefined
  if (!Array.isArray(raw) || raw.length > MAX_SESSION_ORDER) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const entry of raw) {
    if (
      typeof entry !== 'string' ||
      entry.length === 0 ||
      entry.length > MAX_SESSION_ORDER_ID_CHARS ||
      entry.trim() !== entry ||
      /\s/.test(entry) ||
      CONTROL_OR_SURROGATE.test(entry)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (!seen.has(entry)) {
      seen.add(entry)
      out.push(entry)
    }
  }
  return out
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

  desktopHandles(): [string, string][] {
    return [...this.projects.values()].flatMap((row): [string, string][] =>
      row.archivedAt == null && row.handle ? [[row.path, row.handle]] : [],
    )
  }

  catalog(projects: Project[], previous?: ReadonlyMap<string, string>) {
    const seen = new Set<string>()
    return projects.flatMap((project) => {
      if (!project.path || !isAbsolutePath(project.path, this.hostPlatform)) {
        throw new PreviewError('request_failed')
      }
      const key = projectKey(project.path, this.hostPlatform)
      if (seen.has(key)) throw new PreviewError('conflict')
      seen.add(key)
      if (project.archivedAt != null) return []
      const row = this.track(project)
      const handle = previous?.get(project.path)
      if (row.handle && handle) row.handle = handle
      return [liveProject(row)]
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

function projectDeepScanProgress(
  raw: ProjectDeepScanProgress,
): ProjectDeepScanProgress | undefined {
  if (!raw || typeof raw !== 'object' || typeof raw.path !== 'string' || !raw.path) return undefined
  if (typeof raw.scanId !== 'string' || !raw.scanId || raw.scanId.length > MAX_SCAN_ID_CHARS) {
    return undefined
  }
  return {
    path: raw.path,
    scanId: raw.scanId,
    scannedDirs: validNonNegInt(raw.scannedDirs) ? raw.scannedDirs : 0,
    maxDirs: validNonNegInt(raw.maxDirs) ? raw.maxDirs : 500,
    foundCount: validNonNegInt(raw.foundCount) ? raw.foundCount : 0,
    currentDepth: validNonNegInt(raw.currentDepth) ? raw.currentDepth : 0,
    maxDepth: validNonNegInt(raw.maxDepth) ? raw.maxDepth : 6,
    ...(raw.done === true ? { done: true } : {}),
  }
}

function sanitizeMoveRefusal(raw: unknown): ProjectMoveRefusal | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const record = raw as Record<string, unknown>
  switch (record.reason) {
    case 'missing':
    case 'same':
    case 'inside':
    case 'contains':
    case 'restricted':
      return { reason: record.reason }
    case 'project':
    case 'extra':
      return {
        reason: record.reason,
        name: sanitizeBrowseLabel(record.name, ''),
      }
    case 'space':
      return {
        reason: 'space',
        missing: validNonNegInt(record.missing) ? record.missing : 0,
      }
    default:
      return null
  }
}

function sanitizeMoveCounts(raw: unknown, targetPlatform: Platform): ProjectMoveCounts | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const record = raw as Record<string, unknown>
  const count = (value: unknown): number => (validNonNegInt(value) ? value : 0)
  const worktrees: ProjectMoveCounts['worktrees'] = []
  if (Array.isArray(record.worktrees)) {
    for (const item of record.worktrees) {
      if (worktrees.length >= MAX_FOLDER_CHANGE_WORKTREES) break
      if (!item || typeof item !== 'object' || Array.isArray(item)) continue
      const wt = item as Record<string, unknown>
      if (
        typeof wt.sessionId !== 'string' ||
        !wt.sessionId.trim() ||
        typeof wt.path !== 'string' ||
        !isAbsolutePath(wt.path, targetPlatform)
      ) {
        continue
      }
      worktrees.push({
        sessionId: sanitizeBrowseLabel(wt.sessionId, wt.sessionId),
        path: wt.path,
      })
    }
  }
  const sanitizeNames = (value: unknown): string[] => {
    if (!Array.isArray(value)) return []
    const out: string[] = []
    for (const item of value) {
      if (out.length >= MAX_FOLDER_CHANGE_AGENTS) break
      if (typeof item !== 'string' || !item.trim()) continue
      out.push(sanitizeBrowseLabel(item, item))
    }
    return out
  }
  return {
    sessions: count(record.sessions),
    archivedSessions: count(record.archivedSessions),
    routines: count(record.routines),
    bots: count(record.bots),
    scripts: count(record.scripts),
    memories: count(record.memories),
    artifacts: count(record.artifacts),
    tasks: count(record.tasks),
    autofix: count(record.autofix),
    projectsInside: count(record.projectsInside),
    worktrees,
    agents: sanitizeNames(record.agents),
    agentsUnsure: sanitizeNames(record.agentsUnsure),
  }
}

function sanitizeFolderCheck(raw: unknown, targetPlatform: Platform): ProjectFolderCheck {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const record = raw as Record<string, unknown>
  if (
    typeof record.to !== 'string' ||
    record.to.includes('\0') ||
    CONTROL_OR_SURROGATE.test(record.to) ||
    !isAbsolutePath(record.to, targetPlatform)
  ) {
    throw new PreviewError('request_failed')
  }
  const refusal = record.refusal === null ? null : sanitizeMoveRefusal(record.refusal)
  if (record.refusal !== null && refusal === null) {
    throw new PreviewError('request_failed')
  }
  const counts = refusal === null ? sanitizeMoveCounts(record.counts, targetPlatform) : null
  if (refusal === null && counts === null) {
    throw new PreviewError('request_failed')
  }
  return { to: record.to, refusal, counts }
}

function sanitizeOpenCheck(raw: unknown, targetPlatform: Platform): ProjectOpenCheck {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const record = raw as Record<string, unknown>
  if (record.lost === null || record.lost === undefined) {
    return { lost: null }
  }
  if (typeof record.lost !== 'object' || Array.isArray(record.lost)) {
    throw new PreviewError('request_failed')
  }
  const lost = record.lost as Record<string, unknown>
  if (
    typeof lost.path !== 'string' ||
    lost.path.includes('\0') ||
    CONTROL_OR_SURROGATE.test(lost.path) ||
    !isAbsolutePath(lost.path, targetPlatform)
  ) {
    throw new PreviewError('request_failed')
  }
  const check = sanitizeFolderCheck(lost.check, targetPlatform)
  const others = Array.isArray(lost.others)
    ? lost.others
        .filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
        .slice(0, MAX_PROJECT_FOLDERS)
        .map((item) => sanitizeBrowseLabel(item, item))
    : []
  return {
    lost: {
      path: lost.path,
      name: sanitizeBrowseLabel(lost.name, path.basename(lost.path) || lost.path),
      archived: lost.archived === true,
      others,
      check,
    },
  }
}

function sanitizeMoveWait(raw: unknown): ProjectMoveWait | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const record = raw as Record<string, unknown>
  if (
    record.kind !== 'session' &&
    record.kind !== 'routine' &&
    record.kind !== 'task' &&
    record.kind !== 'terminal'
  ) {
    return null
  }
  if (
    typeof record.id !== 'string' ||
    record.id.length === 0 ||
    record.id.length > MAX_SESSION_ORDER_ID_CHARS ||
    CONTROL_OR_SURROGATE.test(record.id)
  ) {
    return null
  }
  return {
    kind: record.kind,
    id: record.id,
    title: typeof record.title === 'string' ? sanitizeBrowseLabel(record.title, '') : '',
  }
}

function sanitizeFolderChangeResult(
  raw: unknown,
  targetPlatform: Platform,
): ProjectFolderChangeResult | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const record = raw as Record<string, unknown>
  if (
    typeof record.id !== 'string' ||
    !record.id.trim() ||
    typeof record.path !== 'string' ||
    !isAbsolutePath(record.path, targetPlatform) ||
    typeof record.to !== 'string' ||
    !isAbsolutePath(record.to, targetPlatform) ||
    typeof record.ok !== 'boolean'
  ) {
    return null
  }
  const error = sanitizeFolderChangeError(record.error)
  return {
    id: record.id,
    path: record.path,
    to: record.to,
    ok: record.ok,
    ...(error !== null ? { error } : {}),
  }
}

function sanitizeFolderChange(raw: unknown, targetPlatform: Platform): ProjectFolderChange {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('request_failed')
  }
  const record = raw as Record<string, unknown>
  let current: ProjectFolderChange['current'] = null
  if (record.current !== null && record.current !== undefined) {
    if (typeof record.current !== 'object' || Array.isArray(record.current)) {
      throw new PreviewError('request_failed')
    }
    const cur = record.current as Record<string, unknown>
    if (
      typeof cur.id !== 'string' ||
      !cur.id.trim() ||
      typeof cur.path !== 'string' ||
      !isAbsolutePath(cur.path, targetPlatform) ||
      typeof cur.to !== 'string' ||
      !isAbsolutePath(cur.to, targetPlatform) ||
      (cur.phase !== 'waiting' && cur.phase !== 'moving')
    ) {
      throw new PreviewError('request_failed')
    }
    const waitingFor: ProjectMoveWait[] = []
    if (Array.isArray(cur.waitingFor)) {
      for (const item of cur.waitingFor) {
        if (waitingFor.length >= MAX_FOLDER_CHANGE_WAIT_ITEMS) break
        const clean = sanitizeMoveWait(item)
        if (clean) waitingFor.push(clean)
      }
    }
    current = {
      id: cur.id,
      path: cur.path,
      to: cur.to,
      phase: cur.phase,
      waitingFor,
    }
  }
  const last =
    record.last === null || record.last === undefined
      ? null
      : sanitizeFolderChangeResult(record.last, targetPlatform)
  return { current, last }
}

function extractConflictRefusal(error: unknown): ProjectMoveRefusal | null {
  if (errorCodeOf(error) !== 'conflict') return null
  if (!error || typeof error !== 'object' || !('data' in error)) return null
  const data = (error as { data?: unknown }).data
  if (!data || typeof data !== 'object' || Array.isArray(data)) return null
  return sanitizeMoveRefusal((data as { refusal?: unknown }).refusal)
}

export class ProjectsService {
  // LiveServices serializes these requests. A newer host event may invalidate
  // an outstanding read, but can never confirm the write on its own.
  private reading?: { path: string; changed?: number | null; invalid?: boolean }
  private readonly browseRoots = new Map<string, BrowseTarget>()
  private readonly browseEntries = new Map<string, BrowseTarget>()
  private readonly activeDeepScans = new Map<string, string>()
  private browseCurrent?: BrowseTarget & { handle: string }
  private browseParent?: BrowseTarget & { handle: string }
  private pendingAdopt?: { path: string; to: string }
  private lastFolderChange: ProjectFolderChange | null = null
  private readonly folderChangeChannel?: HostFolderChangeChannel
  private readonly unsubFolderChangeStatus?: () => void
  private handling = false
  private subscribed = false
  private closed = false
  private eventSeq = 0

  constructor(
    private readonly ctx: ServiceContext,
    private readonly options: ProjectsServiceOptions = {},
  ) {
    this.folderChangeChannel = this.resolveFolderChangeChannel()
    if (this.folderChangeChannel) {
      this.unsubFolderChangeStatus = this.folderChangeChannel.subscribe((status) => {
        if (this.closed) return
        this.ctx.emit(0, { event: 'folderChangeStatus', ...status })
      })
    }
  }

  private resolveFolderChangeChannel(): HostFolderChangeChannel | undefined {
    if (this.options.folderChangeChannel) return this.options.folderChangeChannel
    if (this.isRemote) return undefined
    try {
      const profile = this.ctx.profile
      return profile ? getHostFolderChangeChannel(profile) : undefined
    } catch {
      return undefined
    }
  }

  private currentFolderChangeStatus(): HostFolderChangeStatus {
    return (
      this.folderChangeChannel?.status() ?? {
        renewing: false,
        slowStart: false,
        stuck: null,
      }
    )
  }

  async close(): Promise<void> {
    this.closed = true
    this.subscribed = false
    this.pendingAdopt = undefined
    this.unsubFolderChangeStatus?.()
    this.activeDeepScans.clear()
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
    if (this.closed) return
    if (event.type === 'projects.folderChangeChanged') {
      try {
        const change = sanitizeFolderChange(event.change, this.hostPlatform)
        this.lastFolderChange = change
        this.ctx.emit(0, {
          event: 'folderChangeChanged',
          change,
          ...this.currentFolderChangeStatus(),
        })
      } catch {
        // Ignore malformed host folder change push events.
      }
      return
    }
    if (event.type === 'projects.deepScanProgress') {
      const progress = projectDeepScanProgress(event.progress)
      if (!progress) return
      const key = isAbsolutePath(progress.path, this.hostPlatform)
        ? projectKey(progress.path, this.hostPlatform)
        : null
      const trackedScan = key ? this.activeDeepScans.get(key) : undefined
      const knownProject = this.ctx.projectDirectory?.get(progress.path)
      if (!trackedScan && !knownProject) return
      if (progress.done && key && trackedScan === progress.scanId) {
        this.activeDeepScans.delete(key)
      }
      this.ctx.emit(0, { event: 'deepScanProgress', progress })
      return
    }
    if (event.type !== 'projects.changed') return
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
        projects.push(projectMeta(project, validGroupIds, this.hostPlatform))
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
        case 'pinGroup':
          return await this.handlePinGroup(raw)
        case 'setPinnedProjectSort':
          return await this.handleSetPinnedProjectSort(raw)
        case 'setPinnedBotOrder':
          return await this.handleSetPinnedBotOrder(raw)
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
        case 'detectIcons':
          return await this.handleDetectIcons(raw)
        case 'deepScan':
          return await this.handleDeepScan(raw)
        case 'cancelDeepScan':
          return await this.handleCancelDeepScan(raw)
        case 'addRepository':
          return await this.handleAddRepository(raw)
        case 'touch':
          return await this.handleTouch(raw)
        case 'skills':
        case 'toggleSkills':
          return await this.handleProjectSkills(raw, action)
        case 'mcp':
          return await this.handleMcp(raw)
        case 'toggleMcp':
          return await this.handleToggleMcp(raw)
        case 'allowMcpConfig':
          return await this.handleAllowMcpConfig(raw)
        case 'worktreeSettings':
          return await this.handleWorktreeSettings(raw)
        case 'updateWorktreeSettings':
          return await this.handleUpdateWorktreeSettings(raw)
        case 'remove':
          return await this.handleRemove(raw)
        case 'archiveCheck':
          return await this.handleArchiveCheck(raw)
        case 'archive':
          return await this.handleArchive(raw)
        case 'unarchive':
          return await this.handleUnarchive(raw)
        case 'browseRoots':
          return await this.handleBrowseRoots(raw)
        case 'browseDir':
          return await this.handleBrowseDir(raw)
        case 'browsePath':
          return await this.handleBrowsePath(raw)
        case 'chooseFolder':
          return await this.handleChooseFolder(raw)
        case 'pathPlaces':
          return await this.handlePathPlaces(raw)
        case 'pathDrives':
          return await this.handlePathDrives(raw)
        case 'pathComplete':
          return await this.handlePathComplete(raw)
        case 'pathMkdir':
          return await this.handlePathMkdir(raw)
        case 'addProject':
          return await this.handleAddProject(raw)
        case 'checkOpen':
          return await this.handleCheckOpen(raw)
        case 'checkFolder':
          return await this.handleCheckFolder(raw)
        case 'changeFolder':
          return await this.handleChangeFolder(raw)
        case 'folderChange':
          return await this.handleFolderChange(raw)
        case 'cancelFolderChange':
          return await this.handleCancelFolderChange(raw)
        case 'editorsList':
          return await this.handleEditorsList(raw)
        case 'editorsOpen':
          return await this.handleEditorsOpen(raw)
        case 'editorsChoose':
          return await this.handleEditorsChoose(raw)
        default:
          throw new PreviewError('unsupported_op')
      }
    } finally {
      this.handling = false
    }
  }

  private async handleEditorsList(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action'])
    if (this.isRemote || !this.options.editors) {
      throw new PreviewError('operation_restricted')
    }
    const list = await this.options.editors.list()
    return { action: 'editorsList', ...list }
  }

  private async handleEditorsOpen(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'editorId'])
    if (this.isRemote || !this.options.editors) {
      throw new PreviewError('operation_restricted')
    }
    if (typeof raw.editorId !== 'string' || raw.editorId.length === 0) {
      throw new PreviewError('invalid_request')
    }
    const target = this.authorize(raw.handle)
    if (this.closed) throw new PreviewError('operation_restricted')
    try {
      const result = await this.options.editors.open(raw.editorId, target.path)
      return { action: 'editorsOpen', ...result }
    } catch {
      throw new PreviewError('request_failed')
    }
  }

  private async handleEditorsChoose(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'programPath'])
    if (this.isRemote || !this.options.editors) {
      throw new PreviewError('operation_restricted')
    }
    const programPath = validateLocalActionPath(raw.programPath, platform)
    if (!programPath) throw new PreviewError('invalid_request')
    const target = this.authorize(raw.handle)
    if (this.closed) throw new PreviewError('operation_restricted')
    try {
      const result = await this.options.editors.chooseApp(programPath, target.path)
      return { action: 'editorsChoose', ...result }
    } catch {
      throw new PreviewError('request_failed')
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

  private async handlePinGroup(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'id', 'pinned'])
    if (typeof raw.id !== 'string' || !raw.id || typeof raw.pinned !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const groupRaw = await this.ctx.port.request('projects.pinGroup', {
      id: raw.id,
      pinned: raw.pinned,
    })
    const snapshot = await this.readSnapshot()
    return { action: 'pinGroup', group: projectGroup(groupRaw), ...snapshot }
  }

  private async handleSetPinnedProjectSort(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'sort'])
    if (raw.sort !== 'custom' && raw.sort !== 'activity' && raw.sort !== 'name') {
      throw new PreviewError('invalid_request')
    }
    await this.ctx.port.request('projects.setPinnedProjectSort', { sort: raw.sort })
    const snapshot = await this.readSnapshot()
    return { action: 'setPinnedProjectSort', ...snapshot }
  }

  private async handleSetPinnedBotOrder(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'order'])
    if (
      !Array.isArray(raw.order) ||
      raw.order.length > 200 ||
      !raw.order.every((item): item is string => typeof item === 'string' && item.length > 0)
    ) {
      throw new PreviewError('invalid_request')
    }
    await this.ctx.port.request('projects.setPinnedBotOrder', { order: raw.order })
    const snapshot = await this.readSnapshot()
    return { action: 'setPinnedBotOrder', ...snapshot }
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
    checkFields(raw, [
      'action',
      'handle',
      'name',
      'groupId',
      'folders',
      'icon',
      'ignoreRepositories',
    ])
    if (
      raw.name === undefined &&
      raw.groupId === undefined &&
      raw.folders === undefined &&
      raw.icon === undefined &&
      raw.ignoreRepositories === undefined
    ) {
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
    let folders: string[] | undefined
    if (raw.folders !== undefined) {
      if (
        !Array.isArray(raw.folders) ||
        raw.folders.length === 0 ||
        raw.folders.length > MAX_PROJECT_FOLDERS
      ) {
        throw new PreviewError('invalid_request')
      }
      const seen = new Set<string>()
      folders = []
      for (const entry of raw.folders) {
        if (
          typeof entry !== 'string' ||
          entry.includes('\0') ||
          CONTROL_OR_SURROGATE.test(entry) ||
          !isAbsolutePath(entry, this.hostPlatform)
        ) {
          throw new PreviewError('invalid_request')
        }
        const canonical = projectPath(entry, this.hostPlatform)
        const key = projectKey(canonical, this.hostPlatform)
        if (!seen.has(key)) {
          seen.add(key)
          folders.push(canonical)
        }
      }
      if (!folders.some((f) => sameProjectPath(f, target.path, this.hostPlatform))) {
        folders.unshift(target.path)
      }
    }
    const icon = raw.icon === undefined ? undefined : validateIconInput(raw.icon)
    let ignoreRepositories: string[] | undefined
    if (raw.ignoreRepositories !== undefined) {
      if (
        !Array.isArray(raw.ignoreRepositories) ||
        raw.ignoreRepositories.length > MAX_IGNORED_REPOS
      ) {
        throw new PreviewError('invalid_request')
      }
      const seen = new Set<string>()
      ignoreRepositories = []
      for (const entry of raw.ignoreRepositories) {
        if (!isSafeRelativeRepoPath(entry)) throw new PreviewError('invalid_request')
        const normalized = entry.trim().replaceAll('\\', '/')
        if (!seen.has(normalized)) {
          seen.add(normalized)
          ignoreRepositories.push(normalized)
        }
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
    let updated: Project
    try {
      updated = await this.ctx.port.request('projects.update', {
        path: target.path,
        ...(name !== undefined && { name }),
        ...(groupId !== undefined && { groupId }),
        ...(folders !== undefined && { folders }),
        ...(icon !== undefined && { icon }),
        ...(ignoreRepositories !== undefined && { ignoreRepositories }),
      })
    } catch (error) {
      throw mapHostError(error)
    }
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
    target.row.missing = confirmed.missing
    target.row.customName = confirmed.customName
    target.row.folders = updated.folders
    target.row.missingFolders = updated.missingFolders
    target.row.suggestedFolders = updated.suggestedFolders
    if (updated.repositories !== undefined) target.row.repositories = updated.repositories
    target.row.ignoreRepositories = updated.ignoreRepositories
    target.row.icon = updated.icon
    return { action: 'update', project: liveProject(target.row), ...snapshot }
  }

  private async handleSetSessionSort(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'target', 'handle', 'sort', 'order'])
    const scope = raw.target
    const sort = raw.sort
    const order = parseSessionOrderInput(raw.order)
    if (scope === 'project') {
      if (!isSessionSortMode(sort)) throw new PreviewError('invalid_request')
      const target = this.authorize(raw.handle)
      await this.verifyActive(target)
      if (this.ctx.projectForPin(target.handle) !== target.row) {
        throw new PreviewError('conflict')
      }
      await this.ctx.port.request('projects.setSessionSort', {
        path: target.path,
        sort,
        ...(order !== undefined ? { order } : {}),
      })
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
      await this.ctx.port.request('projects.setSessionSort', {
        path: null,
        sort,
        ...(order !== undefined ? { order } : {}),
      })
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
      await this.ctx.port.request('projects.setSessionSort', {
        pinned: true,
        sort,
        ...(order !== undefined ? { order } : {}),
      })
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
    let rescanned: Project
    try {
      rescanned = await this.ctx.port.request('projects.rescan', { path: target.path })
    } catch (error) {
      throw mapHostError(error)
    }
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
    if (rescanned.folders !== undefined) target.row.folders = rescanned.folders
    target.row.missingFolders = rescanned.missingFolders
    target.row.suggestedFolders = rescanned.suggestedFolders
    if (rescanned.repositories !== undefined) {
      target.row.repositories = rescanned.repositories
    }
    const snapshot = await this.readSnapshot()
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    return { action: 'rescan', project: liveProject(target.row), ...snapshot }
  }

  private async handleDetectIcons(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    let rawIcons: DetectedProjectIcon[]
    try {
      rawIcons = await this.ctx.port.request('projects.detectIcons', { path: target.path })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    const icons: DetectedProjectIcon[] = []
    if (Array.isArray(rawIcons)) {
      for (const item of rawIcons) {
        if (icons.length >= MAX_DETECTED_ICONS) break
        if (!item || typeof item !== 'object') continue
        if (!isSafeRelativeRepoPath(item.relativePath)) continue
        if (typeof item.mimeType !== 'string' || !ICON_SOURCE_MIME_SET.has(item.mimeType)) continue
        if (
          typeof item.dataUrl !== 'string' ||
          item.dataUrl.length === 0 ||
          item.dataUrl.length > PROJECT_ICON_IMAGE_DATA_URL_MAX_CHARS * 4 ||
          !SAFE_DATA_IMAGE_RE.test(item.dataUrl)
        ) {
          continue
        }
        const width =
          typeof item.width === 'number' && Number.isSafeInteger(item.width) && item.width > 0
            ? item.width
            : undefined
        const height =
          typeof item.height === 'number' && Number.isSafeInteger(item.height) && item.height > 0
            ? item.height
            : undefined
        icons.push({
          relativePath: item.relativePath.trim().replaceAll('\\', '/'),
          mimeType: item.mimeType as ProjectIconSourceMimeType,
          dataUrl: item.dataUrl,
          ...(width !== undefined ? { width } : {}),
          ...(height !== undefined ? { height } : {}),
        })
      }
    }
    return { action: 'detectIcons', path: target.path, icons }
  }

  private async handleDeepScan(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'scanId'])
    const target = this.authorize(raw.handle)
    let scanId: string
    if (raw.scanId === undefined) {
      scanId = `deep-${randomUUID()}`
    } else if (
      typeof raw.scanId === 'string' &&
      raw.scanId.trim().length > 0 &&
      raw.scanId.length <= MAX_SCAN_ID_CHARS &&
      !CONTROL_OR_SURROGATE.test(raw.scanId)
    ) {
      scanId = raw.scanId.trim()
    } else {
      throw new PreviewError('invalid_request')
    }
    const key = projectKey(target.path, this.hostPlatform)
    this.activeDeepScans.set(key, scanId)
    try {
      const scanned = await this.ctx.port.request('projects.deepScan', {
        path: target.path,
        scanId,
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      if (
        !scanned ||
        typeof scanned !== 'object' ||
        !scanned.project ||
        !sameProjectPath(scanned.project.path, target.path, this.hostPlatform)
      ) {
        throw new PreviewError('request_failed')
      }
      if (this.ctx.projectForPin(target.handle) === target.row) {
        target.row.missing = Boolean(scanned.project.missing)
        if (scanned.project.repositories !== undefined) {
          target.row.repositories = scanned.project.repositories
        }
      }
      const snapshot = await this.readSnapshot()
      const added = Array.isArray(scanned.added)
        ? scanned.added.filter(
            (entry): entry is string =>
              typeof entry === 'string' && isAbsolutePath(entry, this.hostPlatform),
          )
        : []
      return {
        action: 'deepScan',
        path: target.path,
        scanId,
        result: {
          scannedDirs: validNonNegInt(scanned.scannedDirs) ? scanned.scannedDirs : 0,
          maxDirs: validNonNegInt(scanned.maxDirs) ? scanned.maxDirs : 500,
          maxDepth: validNonNegInt(scanned.maxDepth) ? scanned.maxDepth : 6,
          added,
          foundCount: validNonNegInt(scanned.foundCount) ? scanned.foundCount : 0,
          truncated: scanned.truncated === true,
          cancelled: scanned.cancelled === true,
        },
        project: liveProject(target.row),
        ...snapshot,
      }
    } catch (error) {
      throw mapHostError(error)
    } finally {
      if (this.activeDeepScans.get(key) === scanId) {
        this.activeDeepScans.delete(key)
      }
    }
  }

  private async handleCancelDeepScan(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'scanId'])
    const target = this.authorize(raw.handle)
    const key = projectKey(target.path, this.hostPlatform)
    let scanId: string | undefined
    if (raw.scanId !== undefined) {
      if (
        typeof raw.scanId !== 'string' ||
        raw.scanId.trim().length === 0 ||
        raw.scanId.length > MAX_SCAN_ID_CHARS ||
        CONTROL_OR_SURROGATE.test(raw.scanId)
      ) {
        throw new PreviewError('invalid_request')
      }
      scanId = raw.scanId.trim()
    } else {
      scanId = this.activeDeepScans.get(key)
    }
    try {
      const res = await this.ctx.port.request(
        'projects.cancelDeepScan',
        scanId !== undefined ? { path: target.path, scanId } : { path: target.path },
      )
      if (this.closed) throw new PreviewError('operation_restricted')
      return {
        action: 'cancelDeepScan',
        path: target.path,
        cancelled: Boolean(res?.cancelled),
      }
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private async handleAddRepository(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'repositoryPath', 'browseHandle'])
    const target = this.authorize(raw.handle)
    const hasPath = raw.repositoryPath !== undefined
    const hasBrowse = raw.browseHandle !== undefined
    if (hasPath === hasBrowse) throw new PreviewError('invalid_request')
    let repositoryPath: string
    if (hasBrowse) {
      if (!validHandle(raw.browseHandle)) throw new PreviewError('invalid_request')
      const found = this.lookupBrowseHandle(raw.browseHandle)
      if (!found) throw new PreviewError('project_unavailable')
      repositoryPath = found.path
    } else {
      if (
        typeof raw.repositoryPath !== 'string' ||
        raw.repositoryPath.includes('\0') ||
        CONTROL_OR_SURROGATE.test(raw.repositoryPath) ||
        !isAbsolutePath(raw.repositoryPath, this.hostPlatform)
      ) {
        throw new PreviewError('invalid_request')
      }
      repositoryPath = projectPath(raw.repositoryPath, this.hostPlatform)
    }
    try {
      const added = await this.ctx.port.request('projects.addRepository', {
        path: target.path,
        repositoryPath,
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      if (
        !added ||
        typeof added !== 'object' ||
        !added.project ||
        !sameProjectPath(added.project.path, target.path, this.hostPlatform) ||
        typeof added.repositoryPath !== 'string'
      ) {
        throw new PreviewError('request_failed')
      }
      if (this.ctx.projectForPin(target.handle) === target.row) {
        target.row.missing = Boolean(added.project.missing)
        if (added.project.repositories !== undefined) {
          target.row.repositories = added.project.repositories
        }
      }
      const snapshot = await this.readSnapshot()
      return {
        action: 'addRepository',
        path: target.path,
        repositoryPath: added.repositoryPath,
        alreadyPresent: added.alreadyPresent === true,
        project: liveProject(target.row),
        ...snapshot,
      }
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private async handleTouch(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    try {
      await this.ctx.port.request('projects.touch', { path: target.path })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    return { action: 'touch', path: target.path }
  }

  private async handleProjectSkills(
    raw: Record<string, unknown>,
    action: 'skills' | 'toggleSkills',
  ): Promise<unknown> {
    const write = action === 'toggleSkills'
    checkFields(raw, write ? ['action', 'handle', 'ids', 'enabled'] : ['action', 'handle'])
    const target = this.authorize(raw.handle)
    const ids = new Set<string>()
    if (write) {
      if (
        typeof raw.enabled !== 'boolean' ||
        !Array.isArray(raw.ids) ||
        !raw.ids.length ||
        raw.ids.length > MAX_PROJECT_SKILLS
      ) {
        throw new PreviewError('invalid_request')
      }
      for (const id of raw.ids) {
        if (
          typeof id !== 'string' ||
          !id.trim() ||
          id.length > 512 ||
          CONTROL_OR_SURROGATE.test(id) ||
          ids.has(id)
        ) {
          throw new PreviewError('invalid_request')
        }
        ids.add(id)
      }
      await this.verifyActive(target)
    }
    const enabled = raw.enabled === true
    const settings = this.options.settings
    const admin = this.options.remoteAdmin
    const assertActive = (): void => {
      if (this.closed || this.ctx.projectForPin(target.handle) !== target.row) {
        throw new PreviewError('conflict')
      }
    }
    const readSkills = async (): Promise<readonly MarketSkill[] | null> => {
      if (settings) return settings.snapshot().marketplace.skills
      if (!admin) return null
      try {
        return (await admin.getSettings()).marketplace?.skills ?? null
      } catch (error) {
        if (isUnknownMethodError(error)) return null
        throw mapHostError(error)
      }
    }
    const skills = await readSkills()
    const disabled = new Set<string>()
    let unknownPlugins = false
    if (skills?.some((skill) => pluginItem(skill.id))) {
      try {
        const { plugins } = await this.ctx.port.request('plugins.list', undefined)
        for (const plugin of plugins) {
          if (plugin.enabled === false) disabled.add(plugin.id)
        }
      } catch (error) {
        if (!isUnknownMethodError(error) && errorCodeOf(error) !== 'forbidden')
          throw mapHostError(error)
        unknownPlugins = true
      }
    }
    const summarize = (items: readonly MarketSkill[]) =>
      buildProjectSkillSummary({
        skills: items,
        projectPath: target.path,
        isPluginDisabled: (id) => {
          const plugin = pluginItem(id)
          return plugin !== null && (unknownPlugins || disabled.has(plugin.pluginId))
        },
      })
    const changed = (items: readonly MarketSkill[]): MarketSkill[] => {
      assertActive()
      const matches = summarize(items).managed.filter(({ skill }) => ids.has(skill.id))
      if (matches.length !== ids.size) throw new PreviewError('not_found')
      if (!matches.every((row) => row.canToggle)) throw new PreviewError('operation_restricted')
      return matches.map(({ skill }) => toggleSkillForProject(skill, target.path, enabled))
    }
    assertActive()
    if (write) {
      if (settings) {
        await settings.mutate((current) => {
          const put = changed(current.marketplace.skills)
          try {
            return mergeSettings(
              current,
              validateSettingsPatch({ marketplace: { skillsEdit: { put } } }),
            )
          } catch (error) {
            if (error instanceof SettingsError) throw new PreviewError('conflict')
            throw error
          }
        })
      } else if (admin && skills) {
        try {
          await admin.updateSettings({ marketplace: { skillsEdit: { put: changed(skills) } } })
        } catch (error) {
          throw mapHostError(error)
        }
      } else {
        throw new PreviewError('operation_restricted')
      }
    }
    const latest = write ? await readSkills() : skills
    assertActive()
    const summary = summarize(latest ?? [])
    const managed = summary.managed
      .slice(0, MAX_PROJECT_SKILLS)
      .map(({ skill, active, scope, canToggle, pluginDisabled }) => ({
        id: skill.id,
        title: sanitizeBrowseLabel(skillTitle(skill), ''),
        description: sanitizeBrowseLabel(skill.description, ''),
        active,
        scope,
        canToggle,
        pluginDisabled,
      }))
    // Project-owned skills are read-only. A switch in the library does not change the files.
    let own: { name: string; description: string; folder: string }[] | undefined
    let ownSupported = true
    if (!write) {
      try {
        const result = await this.ctx.port.request('projects.skills', { path: target.path })
        if (!Array.isArray(result?.skills)) throw new PreviewError('request_failed')
        own = result.skills
          .slice(0, MAX_PROJECT_SKILLS)
          .map((item) => {
            if (!isSafeRelativeRepoPath(item?.folder)) throw new PreviewError('request_failed')
            return {
              name: sanitizeBrowseLabel(item.name, ''),
              description: sanitizeBrowseLabel(item.description, ''),
              folder: sanitizeBrowseLabel(item.folder, ''),
            }
          })
          .sort((a, b) => a.name.localeCompare(b.name) || a.folder.localeCompare(b.folder))
      } catch (error) {
        if (!isUnknownMethodError(error)) throw mapHostError(error)
        ownSupported = false
        own = []
      }
    }
    assertActive()
    return {
      action,
      path: target.path,
      managed,
      managedSupported: latest !== null,
      own,
      ownSupported,
    }
  }

  private async readProjectMcpOverview(targetPath: string): Promise<SafeProjectMcpOverview> {
    let rawOverview: unknown
    try {
      rawOverview = await this.ctx.port.request('projects.mcp', { path: targetPath })
    } catch (error) {
      if (isUnknownMethodError(error)) {
        return {
          folder: targetPath,
          declared: [],
          consentStatus: null,
          unsupported: true,
        }
      }
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!rawOverview || typeof rawOverview !== 'object' || Array.isArray(rawOverview)) {
      throw new PreviewError('request_failed')
    }
    const rec = rawOverview as Record<string, unknown>
    const folder =
      typeof rec.folder === 'string' && isAbsolutePath(rec.folder, this.hostPlatform)
        ? rec.folder
        : targetPath
    const consentStatus =
      rec.consentStatus === 'allowed' ||
      rec.consentStatus === 'skipped' ||
      rec.consentStatus === 'mixed'
        ? rec.consentStatus
        : null
    const declared: SafeDeclaredMcpServer[] = []
    if (Array.isArray(rec.declared)) {
      for (const item of rec.declared) {
        if (declared.length >= MAX_DECLARED_MCP) break
        if (!item || typeof item !== 'object') continue
        const entry = item as Record<string, unknown>
        if (typeof entry.name !== 'string' || !entry.name.trim()) continue
        const consent =
          entry.consent === 'allowed' || entry.consent === 'skipped' || entry.consent === 'pending'
            ? entry.consent
            : 'pending'
        const files = Array.isArray(entry.files)
          ? entry.files
              .filter((f): f is string => typeof f === 'string' && f.trim().length > 0)
              .slice(0, 8)
              .map((f) => sanitizeBrowseLabel(f, f))
          : []
        const filePath =
          typeof entry.filePath === 'string' && isAbsolutePath(entry.filePath, this.hostPlatform)
            ? entry.filePath
            : folder
        declared.push({
          name: sanitizeBrowseLabel(entry.name, 'server'),
          target: sanitizeBrowseLabel(entry.target, ''),
          files,
          filePath,
          consent,
        })
      }
    }
    return { folder, declared, consentStatus }
  }

  private async readManagedMcpServers(
    targetPath: string,
    declared: readonly SafeDeclaredMcpServer[],
  ): Promise<{ managed: SafeProjectManagedMcpServer[]; managedSupported: boolean }> {
    let servers: readonly MarketServer[] | null = null
    if (this.options.settings) {
      servers = structuredClone(this.options.settings.snapshot().marketplace.mcp)
    } else if (this.options.remoteAdmin) {
      try {
        const part = await this.options.remoteAdmin.getSettings()
        servers = structuredClone(part.marketplace?.mcp ?? [])
      } catch (error) {
        if (isUnknownMethodError(error)) {
          return { managed: [], managedSupported: false }
        }
        throw mapHostError(error)
      }
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!servers) return { managed: [], managedSupported: false }

    const disabledPlugins = new Set<string>()
    try {
      const { plugins } = await this.ctx.port.request('plugins.list', undefined)
      if (Array.isArray(plugins)) {
        for (const plugin of plugins) {
          if (
            plugin &&
            typeof plugin === 'object' &&
            plugin.enabled === false &&
            typeof plugin.id === 'string'
          ) {
            disabledPlugins.add(plugin.id)
          }
        }
      }
    } catch {
      // Older hosts or restricted scopes may omit plugins.list; treat all plugins as enabled.
    }
    if (this.closed) throw new PreviewError('operation_restricted')

    const summary = buildProjectMcpSummary({
      servers,
      projectPath: targetPath,
      declared,
      isPluginDisabled: (serverId) => {
        const ref = pluginItem(serverId)
        return ref !== null && disabledPlugins.has(ref.pluginId)
      },
    })
    const managed: SafeProjectManagedMcpServer[] = summary.managed
      .slice(0, MAX_DECLARED_MCP)
      .map((item) => {
        const rawEndpoint = specRuns(item.server.spec)
        const endpoint = rawEndpoint ? sanitizeBrowseLabel(rawEndpoint, '') : ''
        const title = item.server.title ? sanitizeBrowseLabel(item.server.title, '') : ''
        return {
          id: item.server.id,
          name: sanitizeBrowseLabel(item.server.name, item.server.id),
          ...(title ? { title } : {}),
          ...(endpoint ? { endpoint } : {}),
          active: item.active,
          scope: item.scope,
          canToggle: item.canToggle,
          pluginDisabled: item.pluginDisabled,
        }
      })
    return { managed, managedSupported: true }
  }

  private async handleMcp(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    const overview = await this.readProjectMcpOverview(target.path)
    const { managed, managedSupported } = await this.readManagedMcpServers(
      target.path,
      overview.declared,
    )
    return { action: 'mcp', path: target.path, overview, managed, managedSupported }
  }

  private async handleToggleMcp(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'serverId', 'enabled'])
    const target = this.authorize(raw.handle)
    if (
      typeof raw.serverId !== 'string' ||
      raw.serverId.trim().length === 0 ||
      raw.serverId.length > MAX_MCP_SERVER_ID_CHARS ||
      CONTROL_OR_SURROGATE.test(raw.serverId) ||
      typeof raw.enabled !== 'boolean'
    ) {
      throw new PreviewError('invalid_request')
    }
    const serverId = raw.serverId.trim()
    const enabled = raw.enabled
    if (this.options.settings) {
      await this.options.settings.mutate((current) => {
        const existing = current.marketplace.mcp.find((s) => s.id === serverId)
        if (!existing) throw new PreviewError('not_found')
        if (!existing.on) throw new PreviewError('operation_restricted')
        const next = toggleServerForProject(structuredClone(existing), target.path, enabled)
        let patch: ReturnType<typeof validateSettingsPatch>
        try {
          patch = validateSettingsPatch({ marketplace: { mcpEdit: { put: [next] } } })
        } catch {
          throw new PreviewError('invalid_request')
        }
        try {
          return mergeSettings(current, patch)
        } catch (error) {
          if (error instanceof SettingsError) throw new PreviewError('conflict')
          throw error
        }
      })
    } else if (this.options.remoteAdmin) {
      const part = await this.options.remoteAdmin.getSettings()
      const current = structuredClone(part.marketplace?.mcp ?? [])
      const existing = current.find((s) => s.id === serverId)
      if (!existing) throw new PreviewError('not_found')
      if (!existing.on) throw new PreviewError('operation_restricted')
      const next = toggleServerForProject(structuredClone(existing), target.path, enabled)
      const edit: ListEdit<MarketServer> = { put: [next] }
      try {
        await this.options.remoteAdmin.updateSettings({ marketplace: { mcpEdit: edit } })
      } catch (error) {
        const message =
          error instanceof Error
            ? error.message
            : error && typeof error === 'object' && 'message' in error
              ? String((error as { message?: unknown }).message ?? '')
              : ''
        if (!NO_MCP_EDITS_RE.test(message)) {
          throw mapHostError(error)
        }
        const replaced = applyListEdit([...current], edit)
        try {
          await this.options.remoteAdmin.updateSettings({ marketplace: { mcp: replaced } })
        } catch (fallbackError) {
          throw mapHostError(fallbackError)
        }
      }
    } else {
      throw new PreviewError('operation_restricted')
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    const overview = await this.readProjectMcpOverview(target.path)
    const { managed, managedSupported } = await this.readManagedMcpServers(
      target.path,
      overview.declared,
    )
    return { action: 'toggleMcp', path: target.path, overview, managed, managedSupported }
  }

  private async handleAllowMcpConfig(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    const before = await this.readProjectMcpOverview(target.path)
    if (before.unsupported) throw new PreviewError('unsupported_op')
    try {
      await this.ctx.port.request('projectConfig.allow', { folder: before.folder })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    const overview = await this.readProjectMcpOverview(target.path)
    const { managed, managedSupported } = await this.readManagedMcpServers(
      target.path,
      overview.declared,
    )
    return { action: 'allowMcpConfig', path: target.path, overview, managed, managedSupported }
  }

  private async handleWorktreeSettings(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    try {
      const settings = await this.ctx.port.request('projects.worktreeSettings', {
        path: target.path,
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      return {
        action: 'worktreeSettings',
        path: target.path,
        unsupported: false,
        settings: sanitizeWorktreeSettings(settings),
      }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        return { action: 'worktreeSettings', path: target.path, unsupported: true }
      }
      throw mapHostError(error)
    }
  }

  private async handleUpdateWorktreeSettings(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'changes'])
    const target = this.authorize(raw.handle)
    const changes = validateWorktreeSettingsChanges(raw.changes, this.hostPlatform)
    let saved: ProjectWorktreeSettings
    try {
      saved = await this.ctx.port.request('projects.updateWorktreeSettings', {
        path: target.path,
        changes,
      })
    } catch (error) {
      if (!isUnknownMethodError(error)) {
        throw mapHostError(error)
      }
      // Match upstream sendChanges fallback for older hosts lacking projects.updateWorktreeSettings.
      try {
        const current = await this.ctx.port.request('projects.worktreeSettings', {
          path: target.path,
        })
        const next: ProjectWorktreeSettings = { ...current, ...changes }
        const settings: ProjectWorktreeSettings = { ...next }
        if (changes.botsOnCurrentBranch === undefined) delete settings.botsOnCurrentBranch
        await this.ctx.port.request('projects.setWorktreeSettings', {
          path: target.path,
          settings,
        })
        saved = next
      } catch (fallbackError) {
        throw mapHostError(fallbackError)
      }
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    return {
      action: 'updateWorktreeSettings',
      path: target.path,
      settings: sanitizeWorktreeSettings(saved),
    }
  }

  private async handleRemove(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const dir = this.ctx.projectDirectory
    if (!dir) throw new PreviewError('operation_restricted')
    const target = this.authorize(raw.handle)
    const current = await this.verifyActive(target)
    if (this.ctx.projectForPin(target.handle) !== target.row) {
      throw new PreviewError('conflict')
    }
    try {
      await this.ctx.port.request('projects.remove', { path: current.path })
    } catch (error) {
      throw mapHostError(error)
    }
    if (this.closed) throw new PreviewError('operation_restricted')
    dir.revoke(current.path)
    const snapshot = await this.readSnapshot()
    if (snapshot.projects.some((p) => sameProjectPath(p.path, current.path, this.hostPlatform))) {
      throw new PreviewError('conflict')
    }
    return { action: 'remove', removedPath: current.path, ...snapshot }
  }

  private async inspectProjectWork(current: Project): Promise<{
    activeSessions: number
    runningSessions: number
    runningWorkCount: number
  }> {
    const folders = current.folders?.length ? current.folders : [current.path]
    const sessions = await this.ctx.port.request('sessions.list', { excludeArchived: true })
    if (this.closed) throw new PreviewError('operation_restricted')
    const ownSessions = sessions.filter(
      (s) =>
        s.archivedAt == null &&
        !s.scratch &&
        folders.some((folder) => sameProjectPath(s.projectPath, folder, this.hostPlatform)),
    )
    const runningSessions = ownSessions.filter(
      (s) =>
        s.status === 'starting' ||
        s.status === 'running' ||
        s.status === 'awaiting_permission' ||
        s.permissionCount > 0 ||
        hasActiveBackgroundWork(s) ||
        s.workPending === true,
    ).length
    let runningWorkCount = 0
    if (ownSessions.length > 0) {
      const work = await this.ctx.port.request('sessions.runningWork', {
        sessionIds: ownSessions.map((s) => s.id),
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      runningWorkCount = Array.isArray(work?.sessions) ? work.sessions.length : 0
    }
    return {
      activeSessions: ownSessions.length,
      runningSessions,
      runningWorkCount,
    }
  }

  private async handleArchiveCheck(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle'])
    const target = this.authorize(raw.handle)
    const current = await this.verifyActive(target)
    const counts = await this.inspectProjectWork(current)
    const needsConfirm = counts.runningSessions > 0 || counts.runningWorkCount > 0
    return {
      action: 'archiveCheck',
      path: current.path,
      ...counts,
      needsConfirm,
    }
  }

  private async handleArchive(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'force'])
    if (raw.force !== undefined && typeof raw.force !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const force = raw.force === true
    const dir = this.ctx.projectDirectory
    const isBusy = this.ctx.projectBusy
    if (!dir || !isBusy) {
      throw new PreviewError('operation_restricted')
    }
    const target = this.authorize(raw.handle)
    if (!force && isBusy(target.path)) throw new PreviewError('session_busy')
    const current = await this.verifyActive(target)
    const folders = current.folders?.length ? current.folders : [current.path]
    if (!force) {
      if (folders.some((folder) => isBusy(folder))) {
        throw new PreviewError('session_busy')
      }
      const counts = await this.inspectProjectWork(current)
      if (counts.runningSessions > 0 || counts.runningWorkCount > 0) {
        throw new PreviewError('session_busy')
      }
    }
    if (
      this.ctx.projectForPin(target.handle) !== target.row ||
      (!force && folders.some((folder) => isBusy(folder)))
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

  private async handlePathPlaces(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action'])
    try {
      const places: PathPlaces = await this.ctx.port.request('paths.places', undefined)
      if (this.closed) throw new PreviewError('operation_restricted')
      const home =
        typeof places?.home === 'string' && isAbsolutePath(places.home, this.hostPlatform)
          ? places.home
          : ''
      const volumes: PathVolume[] = []
      if (Array.isArray(places?.volumes)) {
        for (const vol of places.volumes) {
          if (volumes.length >= MAX_VOLUMES) break
          if (!vol || typeof vol !== 'object') continue
          if (typeof vol.path !== 'string' || !isAbsolutePath(vol.path, this.hostPlatform)) continue
          volumes.push({
            name: sanitizeBrowseLabel(vol.name, vol.path),
            path: vol.path,
          })
        }
      }
      return { action: 'pathPlaces', home, volumes, supported: true }
    } catch (error) {
      if (!isUnknownMethodError(error)) {
        throw mapHostError(error)
      }
      // Fallback for older hosts lacking paths.places: compose from paths.complete('~') + paths.drives.
      let home = ''
      try {
        const comp = await this.ctx.port.request('paths.complete', { path: '~' })
        if (typeof comp?.folder === 'string' && isAbsolutePath(comp.folder, this.hostPlatform)) {
          home = comp.folder
        }
      } catch {
        home = ''
      }
      const volumes: PathVolume[] = []
      try {
        const drives = await this.ctx.port.request('paths.drives', undefined)
        if (Array.isArray(drives)) {
          for (const drive of drives.slice(0, MAX_DRIVES)) {
            if (typeof drive === 'string' && isAbsolutePath(drive, this.hostPlatform)) {
              volumes.push({ name: sanitizeBrowseLabel(drive, drive), path: drive })
            }
          }
        }
      } catch {
        // Older hosts or non-Windows hosts may return empty or reject paths.drives.
      }
      if (this.closed) throw new PreviewError('operation_restricted')
      return { action: 'pathPlaces', home, volumes, supported: false }
    }
  }

  private async handlePathDrives(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action'])
    try {
      const rawDrives = await this.ctx.port.request('paths.drives', undefined)
      if (this.closed) throw new PreviewError('operation_restricted')
      const drives = Array.isArray(rawDrives)
        ? rawDrives
            .filter(
              (d): d is string =>
                typeof d === 'string' && d.length > 0 && isAbsolutePath(d, this.hostPlatform),
            )
            .slice(0, MAX_DRIVES)
        : []
      return { action: 'pathDrives', drives, supported: true }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        return { action: 'pathDrives', drives: [], supported: false }
      }
      throw mapHostError(error)
    }
  }

  private async handlePathComplete(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'path'])
    if (typeof raw.path !== 'string' || !isCompletablePath(raw.path, this.hostPlatform)) {
      throw new PreviewError('invalid_request')
    }
    try {
      const completion = await this.ctx.port.request('paths.complete', { path: raw.path })
      if (this.closed) throw new PreviewError('operation_restricted')
      if (!completion || typeof completion !== 'object' || typeof completion.folder !== 'string') {
        throw new PreviewError('request_failed')
      }
      const entries = Array.isArray(completion.entries)
        ? completion.entries
            .filter(
              (entry) =>
                entry &&
                typeof entry === 'object' &&
                typeof entry.name === 'string' &&
                validBrowseDirName(entry.name) &&
                (entry.kind === 'folder' || entry.kind === 'file'),
            )
            .slice(0, MAX_BROWSE_DIRS)
            .map((entry) => ({
              name: entry.name,
              kind: entry.kind,
              executable: Boolean(entry.executable),
              ...(entry.repo === true ? { repo: true as const } : {}),
            }))
        : []
      const exact =
        completion.exact &&
        typeof completion.exact === 'object' &&
        (completion.exact.kind === 'folder' || completion.exact.kind === 'file')
          ? {
              kind: completion.exact.kind,
              executable: Boolean(completion.exact.executable),
            }
          : null
      const error =
        completion.error === 'denied' ||
        completion.error === 'missing' ||
        completion.error === 'unreadable'
          ? completion.error
          : undefined
      return {
        action: 'pathComplete',
        folder: completion.folder,
        entries,
        exact,
        ...(error !== undefined ? { error } : {}),
      }
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private async handlePathMkdir(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'parent', 'name'])
    if (
      typeof raw.parent !== 'string' ||
      !isCompletablePath(raw.parent, this.hostPlatform) ||
      typeof raw.name !== 'string'
    ) {
      throw new PreviewError('invalid_request')
    }
    const name = normalizeFolderName(raw.name)
    if (validateFolderName(name, this.hostPlatform) !== null) {
      throw new PreviewError('invalid_request')
    }
    try {
      const created = await this.ctx.port.request('paths.mkdir', {
        parent: raw.parent,
        name,
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      if (
        !created ||
        typeof created !== 'object' ||
        typeof created.path !== 'string' ||
        !isAbsolutePath(created.path, this.hostPlatform)
      ) {
        throw new PreviewError('request_failed')
      }
      return { action: 'pathMkdir', path: created.path }
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private async handleAddProject(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'path', 'asNew'])
    const dir = this.ctx.projectDirectory
    if (!dir) throw new PreviewError('operation_restricted')
    if (
      typeof raw.path !== 'string' ||
      raw.path.includes('\0') ||
      CONTROL_OR_SURROGATE.test(raw.path) ||
      !isAbsolutePath(raw.path, this.hostPlatform)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (raw.asNew !== undefined && typeof raw.asNew !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const targetPath = projectPath(raw.path, this.hostPlatform)
    try {
      const added = await this.ctx.port.request('projects.add', {
        path: targetPath,
        ...(raw.asNew === true ? { asNew: true } : {}),
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      if (
        !added ||
        typeof added !== 'object' ||
        added.archivedAt != null ||
        typeof added.path !== 'string' ||
        !isAbsolutePath(added.path, this.hostPlatform)
      ) {
        throw new PreviewError('conflict')
      }
      const tracked = dir.track(added)
      this.pendingAdopt = undefined
      const snapshot = await this.readSnapshot()
      return { action: 'addProject', project: liveProject(tracked), ...snapshot }
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private validateTargetFolder(rawTo: unknown): string {
    if (
      typeof rawTo !== 'string' ||
      rawTo.length === 0 ||
      rawTo.length > MAX_PATH_CHARS ||
      rawTo.includes('\0') ||
      CONTROL_OR_SURROGATE.test(rawTo) ||
      !isAbsolutePath(rawTo, this.hostPlatform)
    ) {
      throw new PreviewError('invalid_request')
    }
    return projectPath(rawTo, this.hostPlatform)
  }

  private resolveFolderChangeSource(raw: Record<string, unknown>): string {
    const hasHandle = raw.handle !== undefined
    const hasPath = raw.path !== undefined
    if (hasHandle === hasPath) throw new PreviewError('invalid_request')
    if (hasHandle) {
      return this.authorize(raw.handle).path
    }
    if (
      typeof raw.path !== 'string' ||
      raw.path.length === 0 ||
      raw.path.length > MAX_PATH_CHARS ||
      raw.path.includes('\0') ||
      CONTROL_OR_SURROGATE.test(raw.path) ||
      !isAbsolutePath(raw.path, this.hostPlatform)
    ) {
      throw new PreviewError('invalid_request')
    }
    const candidate = projectPath(raw.path, this.hostPlatform)
    const active = this.ctx.projectDirectory?.get(candidate)
    if (active) return projectPath(active.path, this.hostPlatform)
    if (
      this.pendingAdopt &&
      sameProjectPath(this.pendingAdopt.path, candidate, this.hostPlatform)
    ) {
      return this.pendingAdopt.path
    }
    throw new PreviewError('project_unavailable')
  }

  private async handleCheckOpen(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'path'])
    const targetPath = this.validateTargetFolder(raw.path)
    try {
      const checked = await this.ctx.port.request('projects.checkOpen', { path: targetPath })
      if (this.closed) throw new PreviewError('operation_restricted')
      const sanitized = sanitizeOpenCheck(checked, this.hostPlatform)
      this.pendingAdopt = sanitized.lost
        ? { path: sanitized.lost.path, to: sanitized.lost.check.to }
        : undefined
      return { action: 'checkOpen', ...sanitized }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        this.pendingAdopt = undefined
        return { action: 'checkOpen', lost: null, unsupported: true }
      }
      throw mapHostError(error)
    }
  }

  private async handleCheckFolder(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'path', 'to'])
    const sourcePath = this.resolveFolderChangeSource(raw)
    const targetTo = this.validateTargetFolder(raw.to)
    try {
      const checked = await this.ctx.port.request('projects.checkFolder', {
        path: sourcePath,
        to: targetTo,
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      const sanitized = sanitizeFolderCheck(checked, this.hostPlatform)
      return { action: 'checkFolder', path: sourcePath, ...sanitized }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        return {
          action: 'checkFolder',
          path: sourcePath,
          to: targetTo,
          refusal: null,
          counts: null,
          unsupported: true,
        }
      }
      throw mapHostError(error)
    }
  }

  private async handleChangeFolder(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action', 'handle', 'path', 'to'])
    const sourcePath = this.resolveFolderChangeSource(raw)
    const targetTo = this.validateTargetFolder(raw.to)
    try {
      const started = await this.ctx.port.request('projects.changeFolder', {
        path: sourcePath,
        to: targetTo,
      })
      if (this.closed) throw new PreviewError('operation_restricted')
      const change = sanitizeFolderChange(started, this.hostPlatform)
      this.lastFolderChange = change
      this.pendingAdopt = undefined
      return {
        action: 'changeFolder',
        change,
        ...this.currentFolderChangeStatus(),
      }
    } catch (error) {
      const refusal = extractConflictRefusal(error)
      if (refusal) {
        return {
          action: 'changeFolder',
          refused: true,
          refusal,
          to: targetTo,
          change: null,
          ...this.currentFolderChangeStatus(),
        }
      }
      if (isUnknownMethodError(error)) {
        throw new PreviewError('unsupported_op')
      }
      throw mapHostError(error)
    }
  }

  private async handleFolderChange(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action'])
    const status = this.currentFolderChangeStatus()
    try {
      const rawChange = await this.ctx.port.request('projects.folderChange', undefined)
      if (this.closed) throw new PreviewError('operation_restricted')
      const change = sanitizeFolderChange(rawChange, this.hostPlatform)
      this.lastFolderChange = change
      return {
        action: 'folderChange',
        change,
        ...this.currentFolderChangeStatus(),
      }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        return {
          action: 'folderChange',
          change: { current: null, last: null },
          unsupported: true,
          ...status,
        }
      }
      if (status.stuck !== null || status.renewing || status.slowStart) {
        return {
          action: 'folderChange',
          change: this.lastFolderChange ?? { current: null, last: null },
          ...status,
        }
      }
      throw mapHostError(error)
    }
  }

  private async handleCancelFolderChange(raw: Record<string, unknown>): Promise<unknown> {
    checkFields(raw, ['action'])
    try {
      const res = await this.ctx.port.request('projects.cancelFolderChange', undefined)
      if (this.closed) throw new PreviewError('operation_restricted')
      return {
        action: 'cancelFolderChange',
        cancelled: Boolean(res?.cancelled),
      }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        throw new PreviewError('unsupported_op')
      }
      throw mapHostError(error)
    }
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
    return await this.listRemoteDirectory(target.path, target.name)
  }

  private async handleBrowsePath(raw: Record<string, unknown>): Promise<unknown> {
    if (!this.isRemote) throw new PreviewError('operation_restricted')
    checkFields(raw, ['action', 'path'])
    if (
      typeof raw.path !== 'string' ||
      raw.path.includes('\0') ||
      CONTROL_OR_SURROGATE.test(raw.path) ||
      !isAbsolutePath(raw.path, this.hostPlatform)
    ) {
      throw new PreviewError('invalid_request')
    }
    let targetPath: string
    try {
      targetPath = projectPath(raw.path, this.hostPlatform)
    } catch {
      throw new PreviewError('invalid_request')
    }
    return await this.listRemoteDirectory(targetPath, targetPath)
  }

  private async listRemoteDirectory(targetPath: string, name: string): Promise<unknown> {
    let response: Awaited<ReturnType<typeof this.ctx.port.request<'fs.listDir'>>>
    try {
      response = await this.ctx.port.request('fs.listDir', {
        path: targetPath,
        includeHidden: false,
        limit: MAX_BROWSE_DIRS,
      })
    } catch (error) {
      throw mapHostError(error)
    }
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
    this.browseCurrent = { handle: currentHandle, path: currentPath, name }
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
