// Live Import & Migration service (`migration.*` actions routed via the `settings` channel).
// Aligns with upstream #3451 (External Tool Migration: Orca, T3 Code, Paseo, offline packages,
// on-demand SHA-256 verified migrator cache), #6809 (Unified Import Bot with zero silent project
// grants), and Session Import 2.0 (`sessions.discoverImportable`, `sessions.previewImportable`,
// `sessions.import`, `sessions.importBatch`, `sessions.registerImportConfigDir`).
//
// Security boundaries:
// - Never accepts arbitrary host RPC names from the wire.
// - Keeps raw `MigrationPlanV1` payloads and single-use `offlineHandle` tokens on the host side
//   keyed by opaque `previewId`, so GPUI sends only boolean category selections and validated
//   per-Bot overrides.
// - Never echoes sensitive credentials or raw filesystem paths outside explicit user-picked flows.

import { randomUUID } from 'node:crypto'
import { basename, isAbsolute } from 'node:path'
import type { HostEvent, Project, SessionSummary } from '@shared/agent-host'
import { isAgentId, isHarnessId, type AgentId, type HarnessId } from '@shared/agents'
import { botLevelOfAccess, type BotGrant } from '@shared/bots'
import {
  isBotOnlyMigrationPlan,
  isMigrationSourceId,
  proposeStandaloneBotIdentity,
  type DetectedSource,
  type MigrationApplyOptions,
  type MigrationBotImportOverride,
  type MigrationCacheStatus,
  type MigrationPlanPreview,
  type MigrationPlanV1,
  type MigrationProgressEvent,
  type MigrationSourceId,
  type MigratedBot,
  type SkippedItem,
} from '@shared/migration-contract'
import {
  DEFAULT_IMPORT_BATCH_CONCURRENCY,
  MAX_DISCOVER_LIMIT,
  MAX_IMPORT_BATCH_CONCURRENCY,
  MAX_IMPORT_BATCH_ITEMS,
  isSessionImportTier,
  type DiscoveredImportProject,
  type DiscoveredImportSession,
  type SessionImportBatchItem,
  type SessionImportPreview,
  type SessionImportTier,
  type UnregisteredConfigDir,
} from '@shared/session-import'
import type { LiveSettings } from './live-settings'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

type Input = Record<string, unknown>

const MAX_STORED_PREVIEWS = 16
const PREVIEW_TTL_MS = 30 * 60_000
const MAX_KNOWN_SESSIONS = 1_500
const MAX_PATH_CHARS = 4_096
const MAX_QUERY_CHARS = 512
const MAX_ID_CHARS = 256
const MAX_NAME_CHARS = 128

const EMPTY_CACHE_STATUS: MigrationCacheStatus = {
  cached: false,
  version: null,
  sizeBytes: 0,
  sha256: null,
  verified: false,
  updatedAt: null,
}

interface StoredPreview {
  plan: MigrationPlanV1
  offlineHandle?: string
  createdAt: number
}

export interface WireDetectedSource {
  source: MigrationSourceId
  label: string
  detected: boolean
  foundCount: number
  summaryHint: string | null
}

export interface WireMigratedBotCandidate {
  id: string
  source: MigrationSourceId
  origin: string
  name: string
  handle: string
  proposedName: string
  proposedHandle: string
  collided: boolean
  existingName: string | null
  description: string | null
  roleSource: string
  roleChars: number
  memoriesCount: number
  skillRefsCount: number
  routinesCount: number
  workspaceFileCount: number
  workspaceMarkdownCount: number
  archiveSizeBytes: number | null
  zipChecked: boolean
  zipTraversalRejectedCount: number
  skippedCredentialCount: number
  secretMemoryLabels: string[]
}

export interface WireGrantableProject {
  path: string
  name: string
}

export interface WireContinueAgent {
  id: AgentId
  harnessId: HarnessId
  name: string
}

export function isMigrationAction(data: unknown): boolean {
  if (!isObject(data)) return false
  return typeof data.action === 'string' && data.action.startsWith('migration.')
}

function isObject(value: unknown): value is Input {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function only(data: Input, keys: readonly string[]): void {
  for (const key of Object.keys(data)) {
    if (key !== 'action' && !keys.includes(key)) {
      throw new PreviewError('unexpected_field')
    }
  }
}

function requireBool(value: unknown): boolean {
  if (typeof value !== 'boolean') throw new PreviewError('invalid_request')
  return value
}

function optionalBool(value: unknown): boolean | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'boolean') throw new PreviewError('invalid_request')
  return value
}

function requireNonEmptyString(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxChars || /[\0\r\n]/.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function optionalString(value: unknown, maxChars: number): string | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed) return undefined
  if (trimmed.length > maxChars || /[\0\r\n]/.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function optionalDedupeKey(value: unknown, maxChars: number): string | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed) return undefined
  if (trimmed.length > maxChars || /[\r\n]/.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function requireAbsolutePath(value: unknown): string {
  const path = requireNonEmptyString(value, MAX_PATH_CHARS)
  if (!isAbsolute(path)) throw new PreviewError('invalid_request')
  return path
}

function optionalAbsolutePath(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined
  const path = optionalString(value, MAX_PATH_CHARS)
  if (path === undefined) return undefined
  if (!isAbsolute(path)) throw new PreviewError('invalid_request')
  return path
}

function parseScanId(raw: unknown): string {
  if (raw === undefined) {
    return `mig-${Date.now().toString(36)}-${randomUUID().slice(0, 8)}`
  }
  const id = requireNonEmptyString(raw, 128)
  if (!/^[a-zA-Z0-9._:-]+$/.test(id)) throw new PreviewError('invalid_request')
  return id
}

function projectDetectedSource(source: DetectedSource): WireDetectedSource {
  return {
    source: source.source,
    label: source.label,
    detected: source.detected,
    foundCount: source.foundPaths.length,
    summaryHint: source.summaryHint ?? null,
  }
}

function skippedItemsForBot(plan: MigrationPlanV1, bot: MigratedBot): SkippedItem[] {
  const botPrefix = bot.sourcePath.replace(/\\/g, '/').toLowerCase()
  return plan.skipped.filter((item) => {
    if (item.source !== bot.source) return false
    if (!item.path) return plan.bots.length === 1
    const normalized = item.path.replace(/\\/g, '/').toLowerCase()
    return normalized === botPrefix || normalized.startsWith(`${botPrefix}/`)
  })
}

function projectBotCandidate(
  plan: MigrationPlanV1,
  bot: MigratedBot,
  existingBots: readonly { name: string; handle: string }[],
): WireMigratedBotCandidate {
  const proposed = proposeStandaloneBotIdentity(bot.name, bot.handle, existingBots)
  const skipped = skippedItemsForBot(plan, bot)
  const secretMemoryLabels = skipped
    .filter((item) => item.category === 'secret-memory')
    .map((item) => item.label)
  const skippedCredentialCount = skipped.filter(
    (item) => item.category === 'credential' || item.category === 'auth-home',
  ).length
  const origin =
    bot.origin ??
    (plan.migratorVersion === 'offline-zip'
      ? 'kettu-zip'
      : plan.migratorVersion === 'offline-folder'
        ? 'folder'
        : bot.source)
  return {
    id: bot.id,
    source: bot.source,
    origin,
    name: bot.name,
    handle: bot.handle,
    proposedName: proposed.name,
    proposedHandle: proposed.handle,
    collided: proposed.collided,
    existingName: proposed.existingName,
    description: bot.description ?? null,
    roleSource: bot.roleSource ?? (bot.roleMarkdown.trim().length > 0 ? 'ROLE.md' : 'none'),
    roleChars: bot.roleMarkdown.length,
    memoriesCount: bot.memories.length,
    skillRefsCount: bot.skillRefs.length,
    routinesCount: bot.routines.length,
    workspaceFileCount: bot.workspaceFileCount ?? 0,
    workspaceMarkdownCount: bot.workspaceMarkdownCount ?? 0,
    archiveSizeBytes: bot.archiveSizeBytes ?? null,
    zipChecked: bot.zipChecked === true,
    zipTraversalRejectedCount: bot.zipTraversalRejectedCount ?? 0,
    skippedCredentialCount,
    secretMemoryLabels,
  }
}

function projectSessionSummary(summary: SessionSummary) {
  return {
    id: summary.id,
    title: summary.title,
    projectPath: summary.projectPath,
    agentId: summary.agentId,
    scratch: summary.scratch === true,
  }
}

function extractCwdMissingError(error: unknown): { missingCwd?: string } | null {
  const data = (error as { data?: { importCode?: unknown; missingCwd?: unknown } } | null)?.data
  if (data?.importCode === 'cwd_missing') {
    return {
      ...(typeof data.missingCwd === 'string' ? { missingCwd: data.missingCwd } : {}),
    }
  }
  return null
}

function errorMessageOf(error: unknown): string {
  if (error instanceof PreviewError) return error.code
  if (error instanceof Error && error.message) return error.message
  return toSafeErrorCode(error, 'request_failed')
}

export class MigrationService {
  private readonly previews = new Map<string, StoredPreview>()
  private readonly activeScans = new Set<string>()
  private readonly knownSessions = new Map<string, DiscoveredImportSession>()
  private readonly knownConfigDirs = new Map<string, UnregisteredConfigDir>()
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: Pick<LiveSettings, 'locale'>,
  ) {}

  private assertOpen(): void {
    if (this.closed) throw new PreviewError('operation_restricted')
  }

  private rememberPreview(preview: MigrationPlanPreview): string {
    const now = Date.now()
    for (const [key, entry] of this.previews) {
      if (now - entry.createdAt >= PREVIEW_TTL_MS) {
        this.previews.delete(key)
      }
    }
    while (this.previews.size >= MAX_STORED_PREVIEWS) {
      const oldest = this.previews.keys().next().value
      if (oldest === undefined) break
      this.previews.delete(oldest)
    }
    const previewId = randomUUID()
    this.previews.set(previewId, {
      plan: preview.plan,
      ...(preview.offlineHandle ? { offlineHandle: preview.offlineHandle } : {}),
      createdAt: now,
    })
    return previewId
  }

  private getStoredPreview(previewId: string): StoredPreview {
    const entry = this.previews.get(previewId)
    if (!entry) throw new PreviewError('not_found')
    if (Date.now() - entry.createdAt >= PREVIEW_TTL_MS) {
      this.previews.delete(previewId)
      throw new PreviewError('not_found')
    }
    return entry
  }

  private rememberDiscovered(
    sessions: readonly DiscoveredImportSession[],
    unregisteredConfigDirs: readonly UnregisteredConfigDir[],
  ): void {
    for (const dir of unregisteredConfigDirs) {
      this.knownConfigDirs.set(`${dir.harnessId}\0${dir.configDir}`, dir)
    }
    for (const session of sessions) {
      if (this.knownSessions.size >= MAX_KNOWN_SESSIONS) {
        const oldest = this.knownSessions.keys().next().value
        if (oldest !== undefined) this.knownSessions.delete(oldest)
      }
      this.knownSessions.set(session.dedupeKey, session)
    }
  }

  private async listExistingBotsBestEffort(): Promise<{ name: string; handle: string }[]> {
    try {
      const list = await this.ctx.port.request('bots.list', undefined)
      return list.bots.map((bot) => ({ name: bot.name, handle: bot.handle }))
    } catch {
      return []
    }
  }

  private async listActiveProjectsBestEffort(): Promise<Project[]> {
    try {
      const projects = await this.ctx.port.request('projects.list', undefined)
      return projects.filter((p) => !p.missing)
    } catch {
      return []
    }
  }

  private async listContinueAgentsBestEffort(): Promise<WireContinueAgent[]> {
    try {
      const agents = await this.ctx.port.request('agents.list', undefined)
      return agents
        .filter((a) => !a.disabled && a.state !== 'not-installed')
        .map((a) => ({ id: a.id, harnessId: a.harnessId, name: a.name }))
    } catch {
      return []
    }
  }

  private async projectPlanPreview(
    action: 'migration.scan' | 'migration.inspectOffline',
    scanId: string,
    preview: MigrationPlanPreview,
    targetName?: string,
  ) {
    const previewId = this.rememberPreview(preview)
    const hasBots = preview.plan.bots.length > 0
    const [existingBots, activeProjects] = hasBots
      ? await Promise.all([this.listExistingBotsBestEffort(), this.listActiveProjectsBestEffort()])
      : [[], []]
    const bots = preview.plan.bots.map((bot) =>
      projectBotCandidate(preview.plan, bot, existingBots),
    )
    const projects: WireGrantableProject[] = activeProjects.map((p) => ({
      path: p.path,
      name: p.name,
    }))
    return {
      action,
      scanId,
      previewId,
      sourceKind: preview.sourceKind,
      sourceLabel: preview.sourceLabel,
      isBotOnly: isBotOnlyMigrationPlan(preview.plan),
      ...(targetName !== undefined ? { targetName } : {}),
      migrator: preview.migrator
        ? {
            version: preview.migrator.version,
            sizeBytes: preview.migrator.sizeBytes,
            sha256Prefix: preview.migrator.sha256.slice(0, 12),
            verified: preview.migrator.verified,
          }
        : null,
      summary: {
        projectsTotal: preview.summary.projectsTotal,
        projectsNew: preview.summary.projectsNew,
        projectsAlreadyAdded: preview.summary.projectsAlreadyAdded,
        projectsRepeated: preview.summary.projectsRepeated ?? 0,
        projectNames: preview.summary.projectNames,
        externalWorktreesCount: preview.summary.externalWorktreesCount,
        sessionsTotal: preview.summary.sessionsTotal,
        sessionsNew: preview.summary.sessionsNew,
        sessionsAlreadyImported: preview.summary.sessionsAlreadyImported,
        sessionsNativeCount: preview.summary.sessionsNativeCount,
        sessionsReplicaCount: preview.summary.sessionsReplicaCount,
        botsTotal: preview.summary.botsTotal,
        botNames: preview.summary.botNames,
        botMemoriesCount: preview.summary.botMemoriesCount,
        botSkillRefsCount: preview.summary.botSkillRefsCount,
        botPausedRoutinesCount: preview.summary.botPausedRoutinesCount,
        repoInitScriptsCount: preview.summary.repoInitScriptsCount,
        repoInitScriptFilenames: preview.summary.repoInitScriptFilenames,
        repoInitScriptPreviews: preview.summary.repoInitScriptPreviews,
        skippedCount: preview.summary.skippedCount,
        skippedItems: preview.summary.skippedItems.map((item) => ({
          source: item.source,
          category: item.category,
          label: item.label,
          reason: item.reason,
        })),
      },
      bots,
      projects,
      warnings: preview.plan.warnings.map((w) => ({
        source: w.source,
        code: w.code,
        label: w.label ?? null,
        message: w.message,
      })),
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type !== 'migration.progress') return
    const p: MigrationProgressEvent = event.progress
    this.ctx.emit(0, {
      event: 'migration.progress',
      progress: {
        scanId: p.scanId,
        stage: p.stage,
        source: p.source,
        percent: p.percent,
        ...(p.version !== undefined ? { version: p.version } : {}),
        ...(p.sizeBytes !== undefined ? { sizeBytes: p.sizeBytes } : {}),
        ...(p.sha256Prefix !== undefined ? { sha256Prefix: p.sha256Prefix } : {}),
        ...(p.message !== undefined ? { message: p.message } : {}),
      },
    })
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    const scans = [...this.activeScans]
    this.activeScans.clear()
    this.previews.clear()
    this.knownSessions.clear()
    this.knownConfigDirs.clear()
    await Promise.allSettled(
      scans.map((scanId) => this.ctx.port.request('migration.cancelScan', { scanId })),
    )
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    this.assertOpen()
    if (!isObject(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    switch (data.action) {
      case 'migration.detect': {
        only(data, [])
        const result = await this.ctx.port.request('migration.detect', undefined)
        return {
          action: 'migration.detect',
          locale: this.settings.locale(),
          sources: result.sources.map(projectDetectedSource),
          cache: result.cache,
        }
      }

      case 'migration.cacheStatus': {
        only(data, [])
        const cache = await this.ctx.port.request('migration.cacheStatus', undefined)
        return {
          action: 'migration.cacheStatus',
          cache,
        }
      }

      case 'migration.clearCache': {
        only(data, [])
        const cleared = await this.ctx.port.request('migration.clearCache', undefined)
        const cache = await this.ctx.port
          .request('migration.cacheStatus', undefined)
          .catch(() => EMPTY_CACHE_STATUS)
        return {
          action: 'migration.clearCache',
          cleared: cleared.cleared,
          cache,
        }
      }

      case 'migration.scan': {
        only(data, ['scanId', 'source', 'sourceDir'])
        if (!isMigrationSourceId(data.source)) throw new PreviewError('invalid_request')
        const scanId = parseScanId(data.scanId)
        const sourceDir = optionalAbsolutePath(data.sourceDir)
        this.activeScans.add(scanId)
        try {
          const preview = await this.ctx.port.request('migration.scan', {
            scanId,
            source: data.source,
            ...(sourceDir ? { sourceDir } : {}),
          })
          return await this.projectPlanPreview('migration.scan', scanId, preview)
        } finally {
          this.activeScans.delete(scanId)
        }
      }

      case 'migration.cancelScan': {
        only(data, ['scanId'])
        const scanId = parseScanId(data.scanId)
        this.activeScans.delete(scanId)
        const result = await this.ctx.port.request('migration.cancelScan', { scanId })
        return {
          action: 'migration.cancelScan',
          scanId,
          cancelled: result.cancelled,
        }
      }

      case 'migration.inspectOffline': {
        only(data, ['scanId', 'targetPath'])
        const scanId = parseScanId(data.scanId)
        const targetPath = requireAbsolutePath(data.targetPath)
        this.activeScans.add(scanId)
        try {
          const preview = await this.ctx.port.request('migration.inspectOffline', {
            scanId,
            targetPath,
          })
          return await this.projectPlanPreview(
            'migration.inspectOffline',
            scanId,
            preview,
            basename(targetPath),
          )
        } finally {
          this.activeScans.delete(scanId)
        }
      }

      case 'migration.apply': {
        only(data, [
          'previewId',
          'importProjects',
          'importSessions',
          'importBots',
          'importRepoInitScripts',
          'clearCacheAfter',
          'botOverrides',
        ])
        const previewId = requireNonEmptyString(data.previewId, MAX_ID_CHARS)
        const stored = this.getStoredPreview(previewId)
        const importProjects = requireBool(data.importProjects)
        const importSessions = requireBool(data.importSessions)
        const importBots = requireBool(data.importBots)
        const importRepoInitScripts = requireBool(data.importRepoInitScripts)
        const clearCacheAfter = optionalBool(data.clearCacheAfter) ?? true

        let botOverrides: MigrationBotImportOverride[] | undefined
        if (data.botOverrides !== undefined) {
          if (!Array.isArray(data.botOverrides) || data.botOverrides.length > 200) {
            throw new PreviewError('invalid_request')
          }
          const validBotIds = new Set(stored.plan.bots.map((b) => b.id))
          const activeProjects = await this.listActiveProjectsBestEffort()
          const projectByPath = new Map(activeProjects.map((p) => [p.path, p]))
          botOverrides = []
          for (const rawOverride of data.botOverrides) {
            if (!isObject(rawOverride)) throw new PreviewError('invalid_request')
            for (const key of Object.keys(rawOverride)) {
              if (!['botId', 'name', 'handle', 'grants'].includes(key)) {
                throw new PreviewError('unexpected_field')
              }
            }
            const botId = requireNonEmptyString(rawOverride.botId, MAX_ID_CHARS)
            if (!validBotIds.has(botId)) throw new PreviewError('invalid_request')
            const name = optionalString(rawOverride.name, MAX_NAME_CHARS)
            const handle = optionalString(rawOverride.handle, MAX_NAME_CHARS)
            let grants: BotGrant[] | undefined
            if (rawOverride.grants !== undefined) {
              if (!Array.isArray(rawOverride.grants) || rawOverride.grants.length > 200) {
                throw new PreviewError('invalid_request')
              }
              grants = []
              for (const rawGrant of rawOverride.grants) {
                if (!isObject(rawGrant)) throw new PreviewError('invalid_request')
                for (const key of Object.keys(rawGrant)) {
                  if (!['path', 'access'].includes(key)) {
                    throw new PreviewError('unexpected_field')
                  }
                }
                const grantPath = requireAbsolutePath(rawGrant.path)
                const access = rawGrant.access
                if (access !== 'read' && access !== 'write') {
                  throw new PreviewError('invalid_request')
                }
                const project = projectByPath.get(grantPath)
                if (!project) throw new PreviewError('invalid_request')
                grants.push({
                  kind: 'project',
                  hostId: null,
                  path: project.path,
                  name: project.name,
                  level: botLevelOfAccess(access),
                })
              }
            }
            const planBot = stored.plan.bots.find((b) => b.id === botId)
            botOverrides.push({
              botId,
              ...(name !== undefined ? { name } : {}),
              ...(handle !== undefined ? { handle } : {}),
              ...(planBot?.avatar ? { avatar: planBot.avatar } : {}),
              ...(grants !== undefined ? { grants } : { grants: [] }),
            })
          }
        }

        const options: MigrationApplyOptions = {
          importProjects,
          importSessions,
          importBots,
          importRepoInitScripts,
          clearCacheAfter,
          ...(botOverrides !== undefined ? { botOverrides } : {}),
        }
        const receipt = await this.ctx.port.request('migration.apply', {
          plan: stored.plan,
          ...(stored.offlineHandle ? { offlineHandle: stored.offlineHandle } : {}),
          options,
        })
        this.previews.delete(previewId)
        const cache = await this.ctx.port
          .request('migration.cacheStatus', undefined)
          .catch(() => null)
        return {
          action: 'migration.apply',
          previewId,
          receipt: {
            projectsAdded: receipt.projectsAdded,
            projectsSkipped: receipt.projectsSkipped,
            projectsRepeated: receipt.projectsRepeated ?? 0,
            projectsFailed: receipt.projectsFailed ?? 0,
            sessionsImported: receipt.sessionsImported,
            sessionsNativeImported: receipt.sessionsNativeImported,
            sessionsReplicaImported: receipt.sessionsReplicaImported,
            sessionsSkipped: receipt.sessionsSkipped,
            sessionsFailed: receipt.sessionsFailed,
            botsCreated: receipt.botsCreated,
            botMemoriesImported: receipt.botMemoriesImported,
            botRoutinesCreatedPaused: receipt.botRoutinesCreatedPaused,
            repoInitScriptsSaved: receipt.repoInitScriptsSaved,
            skippedItems: receipt.skippedItems.map((item) => ({
              source: item.source,
              category: item.category,
              label: item.label,
              reason: item.reason,
            })),
            warnings: receipt.warnings.map((w) => ({
              source: w.source,
              code: w.code,
              label: w.label ?? null,
              message: w.message,
            })),
            cacheCleared: receipt.cacheCleared,
            errors: receipt.errors,
            createdBotIds: receipt.createdBotIds ?? [],
          },
          cache,
        }
      }

      case 'migration.discoverSessions': {
        only(data, [
          'projectPath',
          'harnessIds',
          'query',
          'hideEmpty',
          'hideImported',
          'includeUnregistered',
          'includeProtocol',
          'limit',
          'cursor',
        ])
        const projectPath =
          data.projectPath === null ? null : optionalAbsolutePath(data.projectPath)
        let harnessIds: HarnessId[] | undefined
        if (data.harnessIds !== undefined) {
          if (!Array.isArray(data.harnessIds) || data.harnessIds.length > 32) {
            throw new PreviewError('invalid_request')
          }
          harnessIds = []
          for (const raw of data.harnessIds) {
            if (typeof raw !== 'string' || !isHarnessId(raw)) {
              throw new PreviewError('invalid_request')
            }
            harnessIds.push(raw)
          }
        }
        const query = optionalString(data.query, MAX_QUERY_CHARS)
        const hideEmpty = optionalBool(data.hideEmpty)
        const hideImported = optionalBool(data.hideImported)
        const includeUnregistered = optionalBool(data.includeUnregistered) ?? true
        const includeProtocol = optionalBool(data.includeProtocol) ?? true
        let limit: number | undefined
        if (data.limit !== undefined) {
          if (typeof data.limit !== 'number' || !Number.isInteger(data.limit) || data.limit < 1) {
            throw new PreviewError('invalid_request')
          }
          limit = Math.min(data.limit, MAX_DISCOVER_LIMIT)
        }
        const cursor = optionalString(data.cursor, 512)

        const [discovered, continueAgents] = await Promise.all([
          this.ctx.port.request('sessions.discoverImportable', {
            ...(projectPath !== undefined ? { projectPath } : {}),
            ...(harnessIds && harnessIds.length > 0 ? { harnessIds } : {}),
            ...(query !== undefined ? { query } : {}),
            ...(hideEmpty !== undefined ? { hideEmpty } : {}),
            ...(hideImported !== undefined ? { hideImported } : {}),
            includeUnregistered,
            includeProtocol,
            ...(limit !== undefined ? { limit } : {}),
            ...(cursor !== undefined ? { cursor } : {}),
          }),
          this.listContinueAgentsBestEffort(),
        ])

        this.rememberDiscovered(discovered.sessions, discovered.unregisteredConfigDirs)
        return {
          action: 'migration.discoverSessions',
          sessions: discovered.sessions,
          projects: discovered.projects as DiscoveredImportProject[],
          unregisteredConfigDirs: discovered.unregisteredConfigDirs,
          warnings: discovered.warnings,
          total: discovered.total,
          nextCursor: discovered.nextCursor,
          continueAgents,
          query: query ?? '',
          projectPath: projectPath ?? null,
        }
      }

      case 'migration.previewSession': {
        only(data, ['dedupeKey', 'harnessId', 'nativeSessionId', 'agentId', 'configDir', 'cwd'])
        const dedupeKey = optionalDedupeKey(data.dedupeKey, 1024)
        const known = dedupeKey ? this.knownSessions.get(dedupeKey) : undefined
        const rawHarness = data.harnessId ?? known?.harnessId
        if (typeof rawHarness !== 'string' || !isHarnessId(rawHarness)) {
          throw new PreviewError('invalid_request')
        }
        const nativeSessionId =
          optionalString(data.nativeSessionId, 512) ?? known?.acpSessionId ?? null
        if (!nativeSessionId) throw new PreviewError('invalid_request')
        const rawAgent = data.agentId !== undefined ? data.agentId : known?.agentId
        let agentId: AgentId | null | undefined
        if (rawAgent === null || rawAgent === undefined) {
          agentId = rawAgent
        } else if (typeof rawAgent === 'string' && isAgentId(rawAgent)) {
          agentId = rawAgent
        } else {
          throw new PreviewError('invalid_request')
        }
        const configDir = known?.configDir ?? optionalAbsolutePath(data.configDir) ?? null
        const cwd = known?.cwd ?? optionalAbsolutePath(data.cwd) ?? null

        const preview: SessionImportPreview = await this.ctx.port.request(
          'sessions.previewImportable',
          {
            harnessId: rawHarness,
            nativeSessionId,
            ...(agentId ? { agentId } : {}),
            ...(configDir ? { configDir } : {}),
            ...(cwd ? { cwd } : {}),
          },
        )
        return {
          action: 'migration.previewSession',
          preview,
        }
      }

      case 'migration.importSession': {
        only(data, [
          'dedupeKey',
          'harnessId',
          'agentId',
          'acpSessionId',
          'projectPath',
          'overrideCwd',
          'configDir',
          'fork',
          'tier',
          'continueWithAgentId',
          'autoAddProject',
          'remoteSessionId',
          'noProject',
        ])
        const dedupeKey = optionalDedupeKey(data.dedupeKey, 1024)
        const known = dedupeKey ? this.knownSessions.get(dedupeKey) : undefined
        const rawHarness = data.harnessId ?? known?.harnessId
        if (typeof rawHarness !== 'string' || !isHarnessId(rawHarness)) {
          throw new PreviewError('invalid_request')
        }
        const acpSessionId = optionalString(data.acpSessionId, 512) ?? known?.acpSessionId ?? null
        if (!acpSessionId) throw new PreviewError('invalid_request')
        let continueWithAgentId: AgentId | undefined
        if (data.continueWithAgentId !== undefined) {
          if (
            typeof data.continueWithAgentId !== 'string' ||
            !isAgentId(data.continueWithAgentId)
          ) {
            throw new PreviewError('invalid_request')
          }
          continueWithAgentId = data.continueWithAgentId
        }
        const rawAgent = data.agentId ?? known?.agentId ?? continueWithAgentId ?? rawHarness
        if (typeof rawAgent !== 'string' || !isAgentId(rawAgent)) {
          throw new PreviewError('invalid_request')
        }
        let tier: SessionImportTier | undefined
        if (data.tier !== undefined) {
          if (!isSessionImportTier(data.tier)) throw new PreviewError('invalid_request')
          tier = data.tier
        } else if (continueWithAgentId) {
          tier = 'replica'
        } else if (known) {
          tier = known.tier
        }
        const noProject = optionalBool(data.noProject) ?? false
        const overrideCwd = optionalAbsolutePath(data.overrideCwd)
        const projectPath = noProject
          ? null
          : (overrideCwd ??
            (data.projectPath === null
              ? null
              : (optionalAbsolutePath(data.projectPath) ??
                known?.attributedProjectPath ??
                known?.cwd ??
                undefined)))
        const configDir = known?.configDir ?? optionalAbsolutePath(data.configDir) ?? null
        const remoteSessionId =
          optionalString(data.remoteSessionId, 512) ?? known?.remoteSessionId ?? undefined
        const fork = optionalBool(data.fork)
        const autoAddProject = optionalBool(data.autoAddProject) ?? true

        try {
          const summary = await this.ctx.port.request('sessions.import', {
            agentId: rawAgent,
            acpSessionId,
            sourceHarnessId: rawHarness,
            ...(projectPath !== undefined ? { projectPath } : {}),
            ...(overrideCwd ? { overrideCwd } : {}),
            ...(configDir ? { configDir } : {}),
            ...(fork ? { fork } : {}),
            ...(tier ? { tier } : {}),
            ...(continueWithAgentId ? { continueWithAgentId } : {}),
            ...(remoteSessionId ? { remoteSessionId } : {}),
            autoAddProject,
          })
          return {
            action: 'migration.importSession',
            ok: true,
            dedupeKey: dedupeKey ?? known?.dedupeKey ?? null,
            session: projectSessionSummary(summary),
          }
        } catch (error) {
          const missing = extractCwdMissingError(error)
          if (missing) {
            return {
              action: 'migration.importSession',
              ok: false,
              dedupeKey: dedupeKey ?? known?.dedupeKey ?? null,
              errorCode: 'cwd_missing',
              needsOverrideCwd: true,
              missingCwd: missing.missingCwd ?? null,
              message: errorMessageOf(error),
            }
          }
          throw error
        }
      }

      case 'migration.importBatch': {
        only(data, ['items', 'concurrency', 'autoAddProject'])
        if (
          !Array.isArray(data.items) ||
          data.items.length === 0 ||
          data.items.length > MAX_IMPORT_BATCH_ITEMS
        ) {
          throw new PreviewError('invalid_request')
        }
        let concurrency = DEFAULT_IMPORT_BATCH_CONCURRENCY
        if (data.concurrency !== undefined) {
          if (
            typeof data.concurrency !== 'number' ||
            !Number.isInteger(data.concurrency) ||
            data.concurrency < 1
          ) {
            throw new PreviewError('invalid_request')
          }
          concurrency = Math.min(data.concurrency, MAX_IMPORT_BATCH_CONCURRENCY)
        }
        const autoAddProject = optionalBool(data.autoAddProject) ?? true
        const items: SessionImportBatchItem[] = []
        for (const rawItem of data.items) {
          if (!isObject(rawItem)) throw new PreviewError('invalid_request')
          for (const key of Object.keys(rawItem)) {
            if (
              ![
                'clientKey',
                'dedupeKey',
                'harnessId',
                'agentId',
                'acpSessionId',
                'projectPath',
                'overrideCwd',
                'configDir',
                'fork',
                'tier',
                'continueWithAgentId',
                'autoAddProject',
                'remoteSessionId',
              ].includes(key)
            ) {
              throw new PreviewError('unexpected_field')
            }
          }
          const dedupeKey = optionalDedupeKey(rawItem.dedupeKey, 1024)
          const known = dedupeKey ? this.knownSessions.get(dedupeKey) : undefined
          const clientKey = optionalDedupeKey(rawItem.clientKey, 1024) ?? dedupeKey
          const acpSessionId =
            optionalString(rawItem.acpSessionId, 512) ?? known?.acpSessionId ?? null
          if (!acpSessionId) throw new PreviewError('invalid_request')

          let harnessId: HarnessId | undefined
          if (rawItem.harnessId !== undefined) {
            if (typeof rawItem.harnessId !== 'string' || !isHarnessId(rawItem.harnessId)) {
              throw new PreviewError('invalid_request')
            }
            harnessId = rawItem.harnessId
          } else if (known) {
            harnessId = known.harnessId
          }

          let agentId: AgentId | undefined
          if (rawItem.agentId !== undefined) {
            if (typeof rawItem.agentId !== 'string' || !isAgentId(rawItem.agentId)) {
              throw new PreviewError('invalid_request')
            }
            agentId = rawItem.agentId
          } else if (known?.agentId) {
            agentId = known.agentId
          }

          let tier: SessionImportTier | undefined
          if (rawItem.tier !== undefined) {
            if (!isSessionImportTier(rawItem.tier)) throw new PreviewError('invalid_request')
            tier = rawItem.tier
          } else if (known) {
            tier = known.tier
          }

          let continueWithAgentId: AgentId | undefined
          if (rawItem.continueWithAgentId !== undefined) {
            if (
              typeof rawItem.continueWithAgentId !== 'string' ||
              !isAgentId(rawItem.continueWithAgentId)
            ) {
              throw new PreviewError('invalid_request')
            }
            continueWithAgentId = rawItem.continueWithAgentId
          }

          const overrideCwd = optionalAbsolutePath(rawItem.overrideCwd)
          const projectPath =
            overrideCwd ??
            (rawItem.projectPath === null
              ? null
              : (optionalAbsolutePath(rawItem.projectPath) ??
                known?.attributedProjectPath ??
                known?.cwd ??
                undefined))
          const configDir = known?.configDir ?? optionalAbsolutePath(rawItem.configDir) ?? null
          const fork = optionalBool(rawItem.fork)
          const itemAutoAdd = optionalBool(rawItem.autoAddProject)
          const remoteSessionId =
            optionalString(rawItem.remoteSessionId, 512) ?? known?.remoteSessionId ?? undefined

          items.push({
            ...(clientKey ? { clientKey } : {}),
            ...(harnessId ? { harnessId } : {}),
            ...(agentId ? { agentId } : {}),
            acpSessionId,
            ...(projectPath !== undefined ? { projectPath } : {}),
            ...(overrideCwd ? { overrideCwd } : {}),
            ...(configDir ? { configDir } : {}),
            ...(fork ? { fork } : {}),
            ...(tier ? { tier } : {}),
            ...(continueWithAgentId ? { continueWithAgentId } : {}),
            ...(itemAutoAdd !== undefined ? { autoAddProject: itemAutoAdd } : {}),
            ...(remoteSessionId ? { remoteSessionId } : {}),
          })
        }

        const result = await this.ctx.port.request('sessions.importBatch', {
          items,
          concurrency,
          autoAddProject,
        })
        return {
          action: 'migration.importBatch',
          importedCount: result.importedCount,
          failedCount: result.failedCount,
          addedProjects: result.addedProjects,
          results: result.results.map((entry) => ({
            index: entry.index,
            clientKey: entry.clientKey ?? null,
            acpSessionId: entry.acpSessionId,
            ok: entry.ok,
            tier: entry.tier ?? null,
            session: entry.session ? projectSessionSummary(entry.session) : null,
            error: entry.error
              ? {
                  code: entry.error.code,
                  message: entry.error.message,
                  needsOverrideCwd: entry.error.needsOverrideCwd === true,
                  missingCwd: entry.error.missingCwd ?? null,
                }
              : null,
          })),
        }
      }

      case 'migration.registerConfigDir': {
        only(data, ['harnessId', 'configDir', 'name'])
        if (typeof data.harnessId !== 'string' || !isHarnessId(data.harnessId)) {
          throw new PreviewError('invalid_request')
        }
        const requestedDir = requireAbsolutePath(data.configDir)
        const known = this.knownConfigDirs.get(`${data.harnessId}\0${requestedDir}`)
        const configDir = known?.configDir ?? requestedDir
        const name = optionalString(data.name, MAX_NAME_CHARS) ?? known?.suggestedName

        const result = await this.ctx.port.request('sessions.registerImportConfigDir', {
          harnessId: data.harnessId,
          configDir,
          ...(name ? { name } : {}),
        })
        return {
          action: 'migration.registerConfigDir',
          agentId: result.agentId,
          name: result.name,
          configDir: result.configDir,
          alreadyRegistered: result.alreadyRegistered,
        }
      }

      default:
        throw new PreviewError('unsupported_op')
    }
  }
}
