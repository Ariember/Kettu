// Oinas's memory service: manages global, project, and bot memory layers in the built-in local
// Markdown store under `<memoryRoot>/{global,projects/<dir>,bots/<botId>}`.
// Enforces input bounds, secret detection, `<kettu-memory>` defanging + `INDEX_BYTES` bounding,
// fail-open session startup, cross-layer `moveToGlobal`, reverse Undo operations, and Claude Code
// memory import.

import { randomBytes } from 'node:crypto'
import { readdir, realpath, rm } from 'node:fs/promises'
import path from 'node:path'
import { longer } from '@shared/artifacts'
import type { AgentId } from '@shared/agents'
import {
  isMemoryEntryId,
  MEMORY_BODY_CHARS,
  MEMORY_DESCRIPTION_CHARS,
  MEMORY_ENTRIES_PER_LAYER,
  MEMORY_TITLE_CHARS,
  type MemoryDraft,
  type MemoryEntry,
  type MemoryImportResult,
  type MemoryImportScan,
  type MemoryImportSource,
  type MemoryLayer,
  type MemoryOverview,
  type MemoryProject,
  type MemoryScope,
  type MemorySource,
} from '@shared/memory'
import type { Platform } from '@shared/platform'
import { pathKey } from '../paths'
import { writeFileAtomic, writeFileAtomicExclusive, type LogFn } from '../storage'
import {
  BuiltinMarkdownDriver,
  contentKey,
  findTitleConflict,
  isValidBotMemoryId,
  readText,
  sha256,
  type BuiltinLayer,
  type DeletedEntry,
} from './builtin-driver'
import {
  ClaudeMemoryCache,
  claudeMemoryDir,
  mapBounded,
  readClaudeMemory,
  type ClaudeMemory,
} from './claude-import'
import {
  BUILTIN_MEMORY_CAPABILITIES,
  type MemoryDriverScope,
  type MemoryListOptions,
  type MemoryListPage,
} from './driver'
import {
  formatEntry,
  isValidBuiltinMemoryId,
  normalizeBody,
  oneLine,
  parseEntry,
} from './entry-file'
import { MemoryError } from './errors'
import { inLayerTurn } from './layer-turns'
import {
  botIndexText,
  botOnlyIndexText,
  indexText,
  type LayerContextInput,
  type MemoryToolAccess,
} from './index-text'
import { secretKind } from './secrets'

export { projectDirName } from './builtin-driver'
export { MemoryError, type MemoryErrorCode } from './errors'

export interface MemoryServiceDeps {
  /** `<host data folder>/memory` */
  root: string
  log: LogFn
  /** Oinas's projects: path and display name. */
  projects(): { path: string; name: string }[]
  /** Claude Code agents of this host and their config dirs, for import. */
  claudeAgents(): { agentId: AgentId; name: string; configDir: string }[]
  /** Optional Bot display name resolver. */
  botName?(botId: string): Promise<string | null> | string | null
  /** Optional UI locale. */
  locale?(): string
  now?(): number
}

const SETTINGS_VERSION = 2
const UNDO_BUILTIN_VERSION = 1
const UNDO_KEPT = 500
const UNDO_DAYS = 30
const DAY_MS = 24 * 60 * 60 * 1000
/** Short-lived cache TTL for `overview()` (invalidated immediately on any write). */
const OVERVIEW_CACHE_MS = 15_000
/** Max concurrent directory/project filesystem operations during `importScan()`. */
const IMPORT_SCAN_CONCURRENCY = 8
/** `<time in base 36>-<8 hex>`, so undo record filenames sort chronologically. */
const UNDO_ID = /^[0-9a-z]{9}-[0-9a-f]{8}$/
const PLATFORM = process.platform as Platform

/** v1 undo record for built-in local Markdown files (raw before text + SHA-256 of after text). */
interface BuiltinUndoRecord {
  version: 1
  layer: MemoryLayer
  project: string | null
  botId?: string | null
  memoryId: string
  /** File text before the write; null when the write created it. */
  before: string | null
  /** SHA-256 of the file text the write left; null when it deleted the file. */
  after: string | null
}

/** Planned additions for one target scope (global or a single project) during `import()`. */
interface ImportPlan {
  layer: 'global' | 'project'
  driverScope: MemoryDriverScope
  entries: MemoryEntry[]
  /** Normalized title and body of every entry held or scheduled for import, to skip copies. */
  held: Set<string>
  adds: Omit<MemoryEntry, 'id'>[]
}

function importContentKey(entry: { title: string; body: string }): string {
  return contentKey({ title: oneLine(entry.title), body: normalizeBody(entry.body) })
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export class MemoryService {
  private on = true
  private botOn = true
  private readonly builtin: BuiltinMarkdownDriver
  private readonly listeners = new Set<(scope?: MemoryScope) => void>()
  /** Serializes writes so counts, IDs, undo checks, and settings mutations see consistent state. */
  private tail: Promise<unknown> = Promise.resolve()
  /** Short-lived cache of `overview()` to avoid rescanning all project folders repeatedly. */
  private overviewCache: { at: number; key: string; value: MemoryOverview } | null = null
  private overviewInFlight: { key: string; promise: Promise<MemoryOverview> } | null = null
  private importScanInFlight: { key: string; promise: Promise<MemoryImportScan> } | null = null
  private overviewVersion = 0
  /** Stat-validated cache for external Claude Code memory folders and deduplicated warnings. */
  private readonly claudeCache = new ClaudeMemoryCache()
  private readonly refusedImportWarnings = new Map<string, string>()

  constructor(private readonly deps: MemoryServiceDeps) {
    this.builtin = new BuiltinMarkdownDriver({
      root: deps.root,
      log: deps.log,
      projects: () => deps.projects(),
      now: () => this.now(),
    })
  }

  private now(): number {
    return this.deps.now?.() ?? Date.now()
  }

  private exclusive<T>(run: () => Promise<T>): Promise<T> {
    const result = this.tail.then(run)
    this.tail = result.catch(() => undefined)
    return result
  }

  private changed(scope?: MemoryScope): void {
    this.overviewVersion++
    this.overviewCache = null
    for (const listener of this.listeners) {
      try {
        listener(scope)
      } catch (error) {
        this.deps.log('error', `A memory listener failed: ${(error as Error).message}`)
      }
    }
  }

  onChange(listener: (scope?: MemoryScope) => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  // Settings.

  private get settingsFile(): string {
    return path.join(this.deps.root, 'settings.json')
  }

  private async persistSettings(next?: { enabled?: boolean; botEnabled?: boolean }): Promise<void> {
    const payload = {
      version: SETTINGS_VERSION,
      enabled: next?.enabled ?? this.on,
      botEnabled: next?.botEnabled ?? this.botOn,
    }
    await writeFileAtomic(this.settingsFile, `${JSON.stringify(payload, null, 2)}\n`)
  }

  /** Reads `settings.json`, safely handling both v1 and legacy v2 provider fields. */
  async load(): Promise<void> {
    const text = await readText(this.settingsFile).catch((error: Error) => {
      this.deps.log('warn', `Could not read memory settings: ${error.message}`)
      return null
    })
    if (text === null) return
    try {
      const data = JSON.parse(text) as Record<string, unknown>
      if (!isRecord(data) || typeof data.enabled !== 'boolean') {
        throw new Error('enabled is not a boolean')
      }
      this.on = data.enabled
      if (typeof data.botEnabled === 'boolean') {
        this.botOn = data.botEnabled
      } else {
        if (data.botEnabled !== undefined) {
          this.deps.log(
            'warn',
            `Invalid memory botEnabled "${String(data.botEnabled)}", defaulting to enabled (${String(data.enabled)})`,
          )
        }
        this.botOn = data.enabled
      }
    } catch (error) {
      this.deps.log(
        'warn',
        `Memory settings are not valid, so memory stays on: ${(error as Error).message}`,
      )
    }
  }

  get enabled(): boolean {
    return this.on
  }

  /** Whether Bot memory (`layer: "bot"`) is enabled independently of global/project memory. */
  get botEnabled(): boolean {
    return this.botOn
  }

  /** Whether `layer` is currently enabled for session injection and MCP memory tools. */
  isLayerEnabled(layer: MemoryLayer): boolean {
    return layer === 'bot' ? this.botOn : this.on
  }

  setEnabled(on: boolean): Promise<void> {
    return this.exclusive(async () => {
      await this.persistSettings({ enabled: on })
      this.on = on
      this.changed()
    })
  }

  setBotEnabled(on: boolean): Promise<void> {
    return this.exclusive(async () => {
      await this.persistSettings({ botEnabled: on })
      this.botOn = on
      this.changed()
    })
  }

  // Scope resolution.

  private knownProject(project: string): { path: string; name: string } | null {
    const key = pathKey(project, PLATFORM)
    return this.deps.projects().find((known) => pathKey(known.path, PLATFORM) === key) ?? null
  }

  /** The local Markdown folder of a Bot's own memory layer. */
  botFolder(botId: string): string {
    return this.builtin.botLayer(botId).dir
  }

  private toDriverScope(scope: MemoryScope): MemoryDriverScope {
    if (scope.layer === 'global') return { layer: 'global' }
    if (scope.layer === 'bot') {
      this.builtin.botLayer(scope.botId)
      return { layer: 'bot', bot: { id: scope.botId, name: scope.botId } }
    }
    const known = this.knownProject(scope.project)
    if (!known) throw new MemoryError('not_found', `Oinas has no project at ${scope.project}.`)
    return { layer: 'project', project: { path: known.path, name: known.name, key: '' } }
  }

  // Validation & secret scanning.

  /** The draft as it is written: trimmed, single-line title/description, within bounds, secret-free. */
  private clean(draft: MemoryDraft): MemoryDraft {
    if (
      typeof draft !== 'object' ||
      draft === null ||
      typeof draft.title !== 'string' ||
      typeof draft.description !== 'string' ||
      typeof draft.body !== 'string'
    ) {
      throw new MemoryError('invalid', 'An entry needs a title, a description and a body.')
    }
    const title = oneLine(draft.title)
    const description = oneLine(draft.description)
    const body = normalizeBody(draft.body)
    if (title === '') throw new MemoryError('invalid', { key: 'memory.titleEmpty' })
    if (longer(title, MEMORY_TITLE_CHARS)) {
      throw new MemoryError('invalid', {
        key: 'memory.titleTooLong',
        params: { max: MEMORY_TITLE_CHARS },
      })
    }
    if (longer(description, MEMORY_DESCRIPTION_CHARS)) {
      throw new MemoryError('invalid', {
        key: 'memory.descriptionTooLong',
        params: { max: MEMORY_DESCRIPTION_CHARS },
      })
    }
    if (longer(body, MEMORY_BODY_CHARS)) {
      throw new MemoryError('invalid', {
        key: 'memory.bodyTooLong',
        params: { max: MEMORY_BODY_CHARS },
      })
    }
    const secret = secretKind(`${title}\n${description}\n${body}`)
    if (secret !== null) {
      throw new MemoryError(
        'secret',
        `This seems to hold ${secret}. Memory never keeps secrets; leave it out.`,
      )
    }
    return { title, description, body }
  }

  /** Checks a write as `save` would and gives the cleaned draft without writing anything. */
  async check(scope: MemoryScope, id: string | null, draft: MemoryDraft): Promise<MemoryDraft> {
    const clean = this.clean(draft)
    return this.exclusive(async () => {
      const driverScope = this.toDriverScope(scope)
      await this.builtin.checkWrite(this.builtin.layerFor(driverScope), id, clean)
      return clean
    })
  }

  /** Checks whether deleting `id` in `scope` is permitted (used before proposing a delete card). */
  async checkDelete(scope: MemoryScope, id: string): Promise<MemoryEntry> {
    const driverScope = this.toDriverScope(scope)
    const entry = await this.builtin.get(driverScope, id)
    if (!entry) throw this.missing(id)
    return entry
  }

  private missing(id: string): MemoryError {
    return new MemoryError('not_found', `No memory entry has the id ${id}.`)
  }

  // Reading.

  private overviewKey(): string {
    const projects = this.deps
      .projects()
      .map((p) => `${p.path}\0${p.name}`)
      .join('\n')
    const agents = this.deps
      .claudeAgents()
      .map((a) => `${a.agentId}\0${a.configDir}`)
      .join('\n')
    return `${this.on ? '1' : '0'}:${this.botOn ? '1' : '0'}\u0001${projects}\u0001${agents}`
  }

  async overview(): Promise<MemoryOverview> {
    const key = this.overviewKey()
    const now = this.now()
    if (
      this.overviewCache &&
      this.overviewCache.key === key &&
      now - this.overviewCache.at < OVERVIEW_CACHE_MS
    ) {
      return this.overviewCache.value
    }
    if (this.overviewInFlight && this.overviewInFlight.key === key) {
      return this.overviewInFlight.promise
    }
    const startVersion = this.overviewVersion
    const promise = (async (): Promise<MemoryOverview> => {
      let countFailed = false
      const readProjects = (): Promise<MemoryProject[]> =>
        Promise.all(
          this.deps.projects().map(async (project): Promise<MemoryProject> => {
            try {
              const ids = await this.builtin.ids(this.builtin.projectLayer(project))
              return { path: project.path, name: project.name, count: ids.length }
            } catch (error) {
              // One unreadable folder must not hide the memory of every other project.
              countFailed = true
              this.deps.log(
                'warn',
                `Could not count the memory of ${project.path}: ${(error as Error).message}`,
              )
              return { path: project.path, name: project.name, count: 0, countUnknown: true }
            }
          }),
        )

      const readGlobal = async (): Promise<MemoryEntry[]> => {
        try {
          const page = await this.builtin.list({ layer: 'global' })
          return page.items
        } catch (error) {
          this.deps.log('warn', `Could not read global memory: ${(error as Error).message}`)
          return []
        }
      }

      const [projects, global, scan] = await Promise.all([
        readProjects(),
        readGlobal(),
        this.importScan(),
      ])
      const importable = scan.sources.reduce((sum, source) => sum + source.entries.length, 0)
      const value: MemoryOverview = {
        enabled: this.on,
        botEnabled: this.botOn,
        global,
        projects,
        importable,
      }
      if (this.overviewVersion === startVersion && !countFailed) {
        this.overviewCache = { at: this.now(), key, value }
      }
      return value
    })().finally(() => {
      if (this.overviewInFlight?.promise === promise) this.overviewInFlight = null
    })
    this.overviewInFlight = { key, promise }
    return promise
  }

  /** Lists entries for `scope` with optional query and pagination metadata. */
  async listPage(scope: MemoryScope, options?: MemoryListOptions): Promise<MemoryListPage> {
    return this.builtin.list(this.toDriverScope(scope), options)
  }

  /** The scope's entries, newest updated first (or matching `options` when supplied). */
  async list(scope: MemoryScope, options?: MemoryListOptions): Promise<MemoryEntry[]> {
    return (await this.listPage(scope, options)).items
  }

  /** The scope's builtin entries that were deleted here, which cloud sync may delete elsewhere. */
  async deletions(scope: MemoryScope): Promise<DeletedEntry[]> {
    return this.builtin.deletions(this.builtin.layerFor(this.toDriverScope(scope)))
  }

  async get(scope: MemoryScope, id: string): Promise<MemoryEntry | null> {
    if (!isMemoryEntryId(id)) return null
    return this.builtin.get(this.toDriverScope(scope), id)
  }

  // Writing.

  /** New entry when `id` is null. Validates limits, refuses secrets. Returns undo id. */
  async save(
    scope: MemoryScope,
    id: string | null,
    draft: MemoryDraft,
    by: MemorySource,
  ): Promise<{ entry: MemoryEntry; undo: string | null }> {
    const clean = this.clean(draft)
    return this.exclusive(async () => {
      const layer = this.builtin.layerFor(this.toDriverScope(scope))
      const { entry, existing, before, after } = await this.builtin.saveWithRaw(
        layer,
        id,
        clean,
        by,
      )
      const undo = await this.recordBuiltinUndo(layer, entry.id, before, after)
      this.deps.log(
        'info',
        `Memory ${existing ? 'updated' : 'added'} ${scope.layer} entry ${entry.id}${by.agentId ? ` for ${by.agentId}` : ''}`,
      )
      this.changed(scope)
      return { entry, undo }
    })
  }

  async remove(
    scope: MemoryScope,
    id: string,
    by: MemorySource,
  ): Promise<{ undo: string | null; title: string }> {
    return this.exclusive(async () => {
      const layer = this.builtin.layerFor(this.toDriverScope(scope))
      const { title, before } = await this.builtin.removeWithRaw(layer, id)
      const undo = await this.recordBuiltinUndo(layer, id, before, null)
      this.deps.log(
        'info',
        `Memory removed ${scope.layer} entry ${id}${by.agentId ? ` for ${by.agentId}` : ''}`,
      )
      this.changed(scope)
      return { undo, title }
    })
  }

  /** Upserts an E2EE synced memory entry into builtin Markdown storage preserving stable ID and timestamp. */
  async syncUpsert(
    scope: MemoryScope,
    input: {
      id: string
      title: string
      description: string
      body: string
      source: MemorySource
      updatedAt: number
    },
  ): Promise<void> {
    if (!isValidBuiltinMemoryId(input.id)) return
    const layer = this.builtin.layerFor(this.toDriverScope(scope))
    const clean = this.clean({
      title: input.title,
      description: input.description,
      body: input.body,
    })
    await this.exclusive(async () => {
      const saved = await inLayerTurn(layer, async () => {
        const entries = await this.builtin.readLayer(layer)
        const existing = await this.builtin.readEntry(layer, input.id)
        if (!existing && entries.length >= MEMORY_ENTRIES_PER_LAYER) return false
        const entry: MemoryEntry = {
          id: input.id,
          ...clean,
          createdAt: existing?.createdAt ?? input.updatedAt,
          updatedAt: input.updatedAt,
          source: {
            agentId: input.source?.agentId ?? null,
            sessionId: input.source?.sessionId ?? null,
          },
        }
        const file = path.join(layer.dir, `${entry.id}.md`)
        await this.builtin.prepare(layer)
        if (existing) {
          await writeFileAtomic(file, formatEntry(entry))
        } else {
          await writeFileAtomicExclusive(file, formatEntry(entry))
        }
        await this.builtin.writeIndex(layer, [
          ...entries.filter((other) => other.id !== entry.id),
          entry,
        ])
        return true
      })
      if (saved) this.changed(scope)
    })
  }

  /** Removes a synced memory entry from builtin Markdown storage (idempotent on missing files). */
  async syncDelete(scope: MemoryScope, id: string): Promise<void> {
    if (!isValidBuiltinMemoryId(id)) return
    const driverScope = this.toDriverScope(scope)
    await this.exclusive(async () => {
      const deleted = await this.builtin.delete(driverScope, id)
      if (!deleted) return
      this.changed(scope)
    })
  }

  /** Moves a project's entry to global memory. */
  async moveToGlobal(project: string, id: string): Promise<MemoryEntry> {
    return this.exclusive(async () => {
      const fromScope = this.toDriverScope({ layer: 'project', project })
      const toScope: MemoryDriverScope = { layer: 'global' }
      const from = this.builtin.layerFor(fromScope)
      const to = this.builtin.globalLayer()
      const entry = await this.builtin.readEntry(from, id)
      if (!entry) throw this.missing(id)
      const moved = await this.builtin.createPreservingId(
        to,
        { title: entry.title, description: entry.description, body: entry.body },
        entry.source,
        id,
        { createdAt: entry.createdAt, updatedAt: entry.updatedAt },
      )
      try {
        const deleted = await this.builtin.delete(fromScope, id)
        if (!deleted) throw this.missing(id)
      } catch (error) {
        await this.builtin.delete(toScope, moved.id).catch((rollbackErr: unknown) => {
          this.deps.log(
            'warn',
            `Failed to roll back moved memory entry ${moved.id}: ${(rollbackErr as Error).message}`,
          )
        })
        throw error
      }
      this.changed()
      return moved
    })
  }

  // Undo.

  private get undoDir(): string {
    return path.join(this.deps.root, 'undo')
  }

  private async writeUndoRecord(
    memoryId: string,
    record: BuiltinUndoRecord,
  ): Promise<string | null> {
    const now = this.now()
    const id = `${now.toString(36).padStart(9, '0')}-${randomBytes(4).toString('hex')}`
    try {
      await writeFileAtomic(path.join(this.undoDir, `${id}.json`), `${JSON.stringify(record)}\n`)
    } catch (error) {
      this.deps.log(
        'warn',
        `Could not record memory undo for ${memoryId}: ${(error as Error).message}`,
      )
      return null
    }
    await this.pruneUndo(now).catch((error: unknown) => {
      this.deps.log('warn', `Could not prune memory undo records: ${(error as Error).message}`)
    })
    return id
  }

  private recordBuiltinUndo(
    layer: BuiltinLayer,
    memoryId: string,
    before: string | null,
    after: string | null,
  ): Promise<string | null> {
    const record: BuiltinUndoRecord = {
      version: UNDO_BUILTIN_VERSION,
      layer: layer.project ? 'project' : layer.botId ? 'bot' : 'global',
      project: layer.project?.path ?? null,
      ...(layer.botId ? { botId: layer.botId } : {}),
      memoryId,
      before,
      after: after === null ? null : sha256(after),
    }
    return this.writeUndoRecord(memoryId, record)
  }

  /** Drops records older than 30 days and all but the newest 500. */
  private async pruneUndo(now: number): Promise<void> {
    const names = (await readdir(this.undoDir).catch(() => [] as string[]))
      .filter((name) => name.endsWith('.json') && UNDO_ID.test(name.slice(0, -5)))
      .sort()
      .reverse()
    const oldest = now - UNDO_DAYS * DAY_MS
    const stale = names.filter(
      (name, index) => index >= UNDO_KEPT || parseInt(name.slice(0, 9), 36) < oldest,
    )
    await Promise.all(stale.map((name) => rm(path.join(this.undoDir, name), { force: true })))
  }

  private async readUndo(undoId: string): Promise<BuiltinUndoRecord | null> {
    const text = await readText(path.join(this.undoDir, `${undoId}.json`))
    if (text === null) return null
    try {
      const raw = JSON.parse(text) as Record<string, unknown>
      if (!isRecord(raw)) return null
      const layer = raw.layer
      if (layer !== 'global' && layer !== 'project' && layer !== 'bot') return null
      if (
        layer === 'project' &&
        (typeof raw.project !== 'string' || raw.project.trim().length === 0)
      ) {
        return null
      }
      if (
        layer === 'bot' &&
        (typeof raw.botId !== 'string' ||
          raw.botId.trim().length === 0 ||
          !isValidBotMemoryId(raw.botId))
      ) {
        return null
      }
      if (layer === 'global' && raw.project !== null && raw.project !== undefined) {
        return null
      }
      if (raw.version !== UNDO_BUILTIN_VERSION && raw.version !== undefined) return null
      const validV1 =
        typeof raw.memoryId === 'string' &&
        isValidBuiltinMemoryId(raw.memoryId) &&
        (raw.before === null || typeof raw.before === 'string') &&
        (raw.after === null || typeof raw.after === 'string')
      return validV1 ? (raw as unknown as BuiltinUndoRecord) : null
    } catch {
      return null
    }
  }

  /** Restores what the write with this undo record replaced, while the entry is as it left it. */
  undo(undoId: string | null): Promise<'undone' | 'changed' | 'gone'> {
    return this.exclusive(async () => {
      if (undoId === null || !UNDO_ID.test(undoId)) return 'gone'
      const record = await this.readUndo(undoId)
      if (!record) return 'gone'
      let scope: MemoryScope
      let known: { path: string; name: string } | null = null
      if (record.layer === 'bot') {
        if (!record.botId || !isValidBotMemoryId(record.botId)) return 'gone'
        scope = { layer: 'bot', botId: record.botId }
      } else if (record.layer === 'project') {
        if (!record.project || record.project.trim().length === 0) return 'gone'
        known = this.knownProject(record.project)
        if (!known) return 'gone'
        scope = { layer: 'project', project: known.path }
      } else {
        scope = { layer: 'global' }
      }

      const layer =
        record.layer === 'bot'
          ? this.builtin.botLayer(record.botId!)
          : known
            ? this.builtin.projectLayer(known)
            : this.builtin.globalLayer()
      const undone = await inLayerTurn(layer, () => this.undoInLayer(layer, record))
      if (!undone) return 'changed'
      await rm(path.join(this.undoDir, `${undoId}.json`), { force: true }).catch(
        (error: unknown) => {
          this.deps.log(
            'warn',
            `Could not remove memory undo record ${undoId}: ${(error as Error).message}`,
          )
        },
      )
      this.deps.log('info', `Memory undid a write to entry ${record.memoryId}`)
      this.changed(scope)
      return 'undone'
    })
  }

  /** False, with nothing written, when the entry is no longer as the write left it. */
  private async undoInLayer(layer: BuiltinLayer, record: BuiltinUndoRecord): Promise<boolean> {
    const file = path.join(layer.dir, `${record.memoryId}.md`)
    const current = await readText(file)
    const asLeft =
      record.after === null
        ? current === null
        : current !== null && sha256(current) === record.after
    if (!asLeft) return false
    if (record.before === null) {
      if (current !== null) {
        await this.builtin.removeEntry(layer, record.memoryId)
      } else {
        await this.builtin.writeIndex(layer, await this.builtin.readLayer(layer))
      }
    } else {
      const entries = await this.builtin.readLayer(layer)
      if (current === null && entries.length >= MEMORY_ENTRIES_PER_LAYER) {
        throw new MemoryError(
          'full',
          `This memory holds ${MEMORY_ENTRIES_PER_LAYER} entries, its limit. Update or forget an entry instead.`,
        )
      }
      const restoredTitle = parseEntry(record.memoryId, record.before).entry.title
      const currentTitle =
        current === null ? null : parseEntry(record.memoryId, current).entry.title
      const twin = findTitleConflict(entries, record.memoryId, currentTitle, restoredTitle)
      if (twin) {
        throw new MemoryError('conflict', {
          key: 'memory.sameTitle',
          params: { id: twin.id },
        })
      }
      await this.builtin.prepare(layer)
      if (current === null) {
        try {
          await writeFileAtomicExclusive(file, record.before)
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === 'EEXIST') return false
          throw error
        }
      } else {
        await writeFileAtomic(file, record.before)
      }
      await this.builtin.writeIndex(layer, await this.builtin.readLayer(layer))
    }
    return true
  }

  // Session-start context (fail-open on errors).

  private async fetchLayerContext(scope: MemoryScope): Promise<LayerContextInput> {
    try {
      const driverScope = this.toDriverScope(scope)
      const ctx = await this.builtin.getSessionContext(driverScope)
      if (ctx.kind === 'text') {
        return {
          text: ctx.text,
          ...(ctx.total !== undefined ? { total: ctx.total } : {}),
          capabilities: BUILTIN_MEMORY_CAPABILITIES,
        }
      }
      return {
        entries: ctx.entries,
        ...(ctx.total !== undefined ? { total: ctx.total } : {}),
        capabilities: BUILTIN_MEMORY_CAPABILITIES,
      }
    } catch (error) {
      const target =
        scope.layer === 'bot'
          ? `bot memory context for ${scope.botId}`
          : `${scope.layer} memory context`
      this.deps.log('warn', `Failed to fetch ${target}; failing open: ${(error as Error).message}`)
      return { unavailable: true, capabilities: BUILTIN_MEMORY_CAPABILITIES }
    }
  }

  /**
   * The text a session starts with; `project` is null for a session without one.
   * Never throws on read error (fails open per layer so session startup is never blocked).
   */
  async index(
    project: string | null,
    tools: boolean | MemoryToolAccess,
    botMemory = false,
  ): Promise<string> {
    const globalPromise = this.fetchLayerContext({ layer: 'global' })
    if (project === null) {
      const global = await globalPromise
      return indexText({ project: null, global, tools, botMemory })
    }
    const known = this.knownProject(project)
    if (!known) {
      this.deps.log('warn', `Memory has no project at ${project}; the session gets global memory`)
      const global = await globalPromise
      return indexText({ project: null, global, tools, botMemory })
    }
    const [global, projectCtx] = await Promise.all([
      globalPromise,
      this.fetchLayerContext({ layer: 'project', project: known.path }),
    ])
    return indexText({
      project: { name: known.name, ...projectCtx },
      global,
      tools,
      botMemory,
    })
  }

  /** Whether both the project layer (when known) and global layer hold zero entries. */
  async listsNothing(project: string | null): Promise<boolean> {
    if ((await this.builtin.readLayer(this.builtin.globalLayer())).length > 0) return false
    const known = project === null ? null : this.knownProject(project)
    if (!known) return true
    return (await this.builtin.readLayer(this.builtin.projectLayer(known))).length === 0
  }

  /** Tool guidance block for Bot sessions when global/project memory is off and Bot memory is on. */
  botOnlyIndex(tools: boolean | MemoryToolAccess): string {
    return botOnlyIndexText({ tools, capabilities: BUILTIN_MEMORY_CAPABILITIES })
  }

  /** Builds the Layer 3 Bot memory index injected into the Bot's conversation; fails open on error. */
  async botIndex(botId: string, tools: boolean | MemoryToolAccess = true): Promise<string> {
    const layer = await this.fetchLayerContext({ layer: 'bot', botId })
    return botIndexText({ bot: layer, tools })
  }

  // Import from Claude Code's own memory.

  /** Names an entry of a source for `import`, which finds it again by reading the source anew. */
  private importKey(agentId: AgentId, project: string, file: string): string {
    return sha256(`${agentId}\u0000${pathKey(project, PLATFORM)}\u0000${file}`).slice(0, 32)
  }

  /** The entry as an import writes it, or null with a deduplicated warning when it would be refused. */
  private importable(folder: string, memory: ClaudeMemory): MemoryDraft | null {
    const warningKey = `${folder}\u0000${memory.file}`
    try {
      const cleaned = this.clean(memory.draft)
      this.refusedImportWarnings.delete(warningKey)
      return cleaned
    } catch (error) {
      const message = (error as Error).message
      const signature = `${memory.modifiedAt}:${message}`
      if (this.refusedImportWarnings.get(warningKey) !== signature) {
        this.refusedImportWarnings.set(warningKey, signature)
        this.deps.log('warn', `Memory import passes over ${memory.file}: ${message}`)
      }
      return null
    }
  }

  async importScan(): Promise<MemoryImportScan> {
    const projects = this.deps.projects()
    const agents = this.deps.claudeAgents()
    const key = [
      String(this.overviewVersion),
      projects.map((project) => `${project.path}\0${project.name}`).join('\n'),
      agents.map((agent) => `${agent.agentId}\0${agent.configDir}`).join('\n'),
    ].join('\u0001')
    if (this.importScanInFlight && this.importScanInFlight.key === key) {
      return this.importScanInFlight.promise
    }
    const promise = this.runImportScan(agents, projects).finally(() => {
      if (this.importScanInFlight?.promise === promise) this.importScanInFlight = null
    })
    this.importScanInFlight = { key, promise }
    return promise
  }

  private async runImportScan(
    agents: { agentId: AgentId; name: string; configDir: string }[],
    projects: { path: string; name: string }[],
  ): Promise<MemoryImportScan> {
    const pairs = agents.flatMap((agent) =>
      projects.map((project) => ({
        agent,
        project,
        folder: claudeMemoryDir(agent.configDir, project.path),
      })),
    )
    if (pairs.length === 0) return { sources: [] }

    // Probe candidate memory folders with bounded concurrency and drop missing folders early.
    const probed = await mapBounded(pairs, IMPORT_SCAN_CONCURRENCY, async (pair) => {
      try {
        const real = await realpath(pair.folder)
        return { ...pair, real }
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code
        if (code === 'ENOENT' || code === 'ENOTDIR') {
          this.claudeCache.delete(pair.folder)
          return null
        }
        return { ...pair, real: pair.folder }
      }
    })

    // Deduplicate symlinked/shared folders in deterministic (agent, project) order.
    const seenReal = new Set<string>()
    const targets: NonNullable<(typeof probed)[number]>[] = []
    for (const entry of probed) {
      if (!entry || seenReal.has(entry.real)) continue
      seenReal.add(entry.real)
      targets.push(entry)
    }
    if (targets.length === 0) return { sources: [] }

    const scanned = await mapBounded(targets, IMPORT_SCAN_CONCURRENCY, async (target) => ({
      target,
      memories: await readClaudeMemory(target.folder, this.deps.log, this.claudeCache),
    }))
    const nonEmpty = scanned.filter((item) => item.memories.length > 0)
    if (nonEmpty.length === 0) return { sources: [] }

    const uniqueProjects = new Map<string, { path: string; name: string }>()
    for (const item of nonEmpty) {
      uniqueProjects.set(pathKey(item.target.project.path, PLATFORM), item.target.project)
    }
    const [globalEntries, projectHeldEntries] = await Promise.all([
      this.builtin.readLayer(this.builtin.globalLayer()),
      mapBounded(
        [...uniqueProjects.entries()],
        IMPORT_SCAN_CONCURRENCY,
        async ([canonical, project]) => {
          const own = await this.builtin.readLayer(this.builtin.projectLayer(project))
          return [canonical, new Set(own.map(importContentKey))] as const
        },
      ),
    ])
    const globalHeld = new Set(globalEntries.map(importContentKey))
    const projectHeld = new Map<string, Set<string>>(projectHeldEntries)

    const sources: MemoryImportSource[] = []
    for (const { target, memories } of nonEmpty) {
      const ownHeld = projectHeld.get(pathKey(target.project.path, PLATFORM))
      const entries = memories.flatMap((memory) => {
        const draft = this.importable(target.folder, memory)
        if (!draft) return []
        const content = importContentKey(draft)
        if (globalHeld.has(content) || ownHeld?.has(content)) return []
        return [
          {
            key: this.importKey(target.agent.agentId, target.project.path, memory.file),
            title: draft.title,
            description: draft.description,
            aboutUser: memory.aboutUser,
          },
        ]
      })
      if (entries.length === 0) continue
      sources.push({
        agentId: target.agent.agentId,
        agentName: target.agent.name,
        project: target.project.path,
        projectName: target.project.name,
        entries,
      })
    }
    return { sources }
  }

  /**
   * Copies the sources' entries into their projects' memory, or global memory for the keys in
   * `global`, skipping what is already there. Refuses the whole import before writing when any
   * layer would overflow.
   */
  import(
    sources: { agentId: AgentId; project: string }[],
    global: string[],
  ): Promise<MemoryImportResult> {
    return this.exclusive(async () => {
      const toGlobal = new Set(global)
      const agents = this.deps.claudeAgents()
      const seenSources = new Set<string>()
      const uniqueProjects = new Map<string, { path: string; name: string }>()
      const candidates: Array<{
        agentId: AgentId
        projectKey: string
        draft: MemoryDraft
        modifiedAt: number
        targetGlobal: boolean
      }> = []

      for (const source of sources) {
        const agent = agents.find((candidate) => candidate.agentId === source.agentId)
        const known = this.knownProject(source.project)
        if (!agent || !known) {
          throw new MemoryError('not_found', 'An import source names an unknown agent or project.')
        }
        const canonicalProject = pathKey(known.path, PLATFORM)
        const sourceKey = `${agent.agentId}\u0000${canonicalProject}`
        if (seenSources.has(sourceKey)) continue
        seenSources.add(sourceKey)
        uniqueProjects.set(canonicalProject, known)

        const folder = claudeMemoryDir(agent.configDir, known.path)
        const memories = await readClaudeMemory(folder, this.deps.log, this.claudeCache)
        for (const memory of memories) {
          const draft = this.importable(folder, memory)
          if (!draft) continue
          candidates.push({
            agentId: agent.agentId,
            projectKey: canonicalProject,
            draft,
            modifiedAt: memory.modifiedAt,
            targetGlobal: toGlobal.has(this.importKey(agent.agentId, known.path, memory.file)),
          })
        }
      }

      const result: MemoryImportResult = { imported: 0, skipped: 0, global: 0 }
      if (candidates.length === 0) {
        this.deps.log('info', 'Memory imported 0 entries, skipped 0')
        return result
      }

      const globalScope: MemoryDriverScope = { layer: 'global' }
      const globalEntries = await this.builtin.readLayer(this.builtin.globalLayer())
      const globalPlan: ImportPlan = {
        layer: 'global',
        driverScope: globalScope,
        entries: globalEntries,
        held: new Set(globalEntries.map(importContentKey)),
        adds: [],
      }

      const referencedProjects = [...uniqueProjects.entries()].filter(([canonical]) =>
        candidates.some((candidate) => candidate.projectKey === canonical),
      )

      const projectPlans = new Map<string, ImportPlan>()
      for (const [canonical, known] of referencedProjects) {
        const driverScope: MemoryDriverScope = {
          layer: 'project',
          project: { path: known.path, name: known.name, key: '' },
        }
        const entries = await this.builtin.readLayer(this.builtin.projectLayer(known))
        projectPlans.set(canonical, {
          layer: 'project',
          driverScope,
          entries,
          held: new Set(entries.map(importContentKey)),
          adds: [],
        })
      }

      for (const candidate of candidates) {
        const own = projectPlans.get(candidate.projectKey)!
        const content = importContentKey(candidate.draft)
        if (own.held.has(content) || globalPlan.held.has(content)) {
          result.skipped++
          continue
        }
        const into = candidate.targetGlobal ? globalPlan : own
        const at = Math.min(candidate.modifiedAt, this.now())
        into.held.add(content)
        into.adds.push({
          ...candidate.draft,
          createdAt: at,
          updatedAt: at,
          source: { agentId: candidate.agentId, sessionId: null },
        })
      }

      const plans: ImportPlan[] = [globalPlan, ...projectPlans.values()]
      for (const plan of plans) {
        if (plan.adds.length === 0) continue
        const builtinLayer = this.builtin.layerFor(plan.driverScope)
        if (plan.entries.length + plan.adds.length > MEMORY_ENTRIES_PER_LAYER) {
          throw new MemoryError(
            'full',
            `${builtinLayer.heading} would go past its limit of ${MEMORY_ENTRIES_PER_LAYER} entries. Remove some first.`,
          )
        }
      }

      try {
        for (const plan of plans) {
          if (plan.adds.length === 0) continue
          const builtinLayer = this.builtin.layerFor(plan.driverScope)
          await inLayerTurn(builtinLayer, async () => {
            const taken = await this.builtin.occupiedIds(builtinLayer)
            for (const entry of plan.entries) taken.add(entry.id)
            await this.builtin.prepare(builtinLayer)
            for (const add of plan.adds) {
              await this.builtin.createEntryFile(
                builtinLayer,
                { title: add.title, description: add.description, body: add.body },
                add.source,
                taken,
                { createdAt: add.createdAt, updatedAt: add.updatedAt, prepared: true },
              )
              result.imported++
              if (plan.layer === 'global') result.global++
            }
            await this.builtin.writeIndex(builtinLayer, await this.builtin.readLayer(builtinLayer))
          })
        }
      } finally {
        if (result.imported > 0) this.changed()
      }

      this.deps.log('info', `Memory imported ${result.imported} entries, skipped ${result.skipped}`)
      return result
    })
  }
}
