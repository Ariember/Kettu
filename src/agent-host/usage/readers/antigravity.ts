// Antigravity (Desktop / IDE / CLI) local usage log reader.
// Discovers product roots, session SQLite DBs, transcript fallbacks, and workspace summaries
// in the native Rust host kernel, decoding protobuf step/gen_metadata rows without reading
// conversation text.

import { existsSync } from 'node:fs'
import { stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId, TokenTotals } from '@shared/thread'
import { isAgyPlaceholderModel } from '../../acp/agy-proto'
import {
  isSqliteReadyForRead,
  sqliteWalStatSignature,
  statSqliteWithWal,
  type SqliteWalStat,
} from '../../acp/agy-sqlite'
import {
  AGY_APP_DATA_DIRS,
  DEFAULT_AGY_APP_DATA_DIR,
  IDE_AGY_APP_DATA_DIR,
  isSafeAgyAppDataDir,
  isSafeAgySessionId,
} from '../../acp/agy-store'
import { normalizeLocalPath } from '../../paths'
import { FailedReads, type FileStamp } from '../failed-reads'
import { unchanged } from '../lines'
import {
  type FileCursor,
  type LogReader,
  type ScanContext,
  type UsageRow,
  type UsageSource,
} from '../model'
import {
  scanAntigravityTranscriptNative,
  type NativeAntigravityTranscriptStep,
} from '../native-records'
import {
  buildAntigravityStepRowsNative,
  dedupeAntigravityRowsNative,
  discoverAntigravityRootsNative,
  discoverAntigravityRootsSyncNative,
  discoverAntigravitySourcesNative,
  probeAntigravitySessionSourceNative,
  readAntigravityWorkspacesNative,
  fromNativeUsageRow,
  resolveStatsKernel,
  type NativeAgyProductRoot,
  type NativeAgyRootsInput,
} from '../native-stats'

const AGENT_ID = 'antigravity'
/**
 * JSON-encoded array of isolated Antigravity agent home folders passed by the agent host so
 * usage scanning covers both `~/.gemini` and every added `antigravity~*` folder.
 */
export const AGY_EXTRA_HOMES_ENV = 'KETTU_ANTIGRAVITY_EXTRA_HOMES'

interface PendingDb {
  kind: 'db'
  agentId: AgentId
  file: string
  sessionId: string
  stat: SqliteWalStat
  cursor: FileCursor | null
}

interface PendingTranscript extends FileStamp {
  kind: 'transcript'
  agentId: AgentId
  file: string
  sessionId: string
  bytes: number
  cursor: FileCursor | null
}

function pathModule(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

function geminiBaseDir(env: ScanContext['env'], home: string, platform: Platform): string {
  const custom = env.ANTIGRAVITY_GEMINI_DIR?.trim()
  if (custom) return custom
  return pathModule(platform).join(home, '.gemini')
}

function buildRootsInput(
  env: ScanContext['env'],
  home: string,
  platform: Platform,
  extraPaths?: readonly string[],
): NativeAgyRootsInput {
  return {
    home,
    platform,
    geminiDir: env.ANTIGRAVITY_GEMINI_DIR ?? null,
    extraHomesJson: env[AGY_EXTRA_HOMES_ENV] ?? null,
    thirdPartyHome: env.T3CODE_HOME ?? null,
    extraPaths: extraPaths ? [...extraPaths] : null,
  }
}

function isMissing(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException).code
  return code === 'ENOENT' || code === 'ENOTDIR'
}

/** Decodes a `file://` workspace URI to a platform-native local absolute path. */
export function decodeWorkspaceUri(uri: string, platform: Platform): string | null {
  const trimmed = uri.trim()
  if (!trimmed) return null
  const normalized = normalizeLocalPath(trimmed, platform)
  if (/^file:\/\//i.test(normalized)) return null
  return normalized || null
}

/** Parses the first workspace directory from `conversation_summaries.workspace_uris`. */
export function parseWorkspaceUris(raw: unknown, platform: Platform): string | null {
  if (typeof raw !== 'string' || raw.trim() === '') return null
  const text = raw.trim()
  try {
    const parsed = JSON.parse(text) as unknown
    if (Array.isArray(parsed)) {
      for (const item of parsed) {
        if (typeof item !== 'string') continue
        const decoded = decodeWorkspaceUri(item, platform)
        if (decoded) return decoded
      }
      return null
    }
    if (typeof parsed === 'string') return decodeWorkspaceUri(parsed, platform)
  } catch {
    // Allow plain non-JSON single URI strings.
  }
  return decodeWorkspaceUri(text, platform)
}

/**
 * Generates an idempotent primary key for Antigravity subagent rows stored under `source = 'kettu'`.
 * Isolated from both parent `ob:` keys and `source = 'log'` `antigravity:` keys.
 */
function subagentKeyPrefix(agentId: AgentId, sessionId: string): string {
  return `ob-sub:${agentId}:${sessionId.toLowerCase()}`
}

export function agySubagentUsageKey(
  agentId: AgentId,
  sessionId: string,
  stepIndex: number,
): string {
  return `${subagentKeyPrefix(agentId, sessionId)}:${stepIndex}`
}

/** 扫描各产品目录的 `conversation_summaries.db`，建立会话 ID 到工作区目录的索引（按文件+WAL 签名缓存，子代理缺省工作区沿父链继承）。 */
export async function readWorkspaceMap(
  roots: readonly string[],
  platform: Platform,
  log: ScanContext['log'],
): Promise<Map<string, string>> {
  const res = await readAntigravityWorkspacesNative(roots, platform)
  for (const warning of res.warnings) log('warn', warning)
  const map = new Map<string, string>()
  for (const [id, project] of Object.entries(res.workspaces)) {
    map.set(id, project)
  }
  return map
}

type ExtractedStep = NativeAntigravityTranscriptStep

interface UsageRowBuildOptions {
  source?: UsageSource
  allowTranscriptFallback?: boolean
  keyOf?: (normCid: string, stepIndex: number) => string
}

// A v1 cursor predates late step updates. Read it again even when the file did not change,
// but still suppress its transcript if the database is temporarily unavailable.
function conversationProgress(raw?: string | null): { current: boolean; hasSteps: boolean } | null {
  if (!raw) return null
  try {
    const cursor = JSON.parse(raw) as {
      v?: unknown
      stepCount?: unknown
      totalSteps?: unknown
    } | null
    if (cursor?.v !== 1 && cursor?.v !== 2) return null
    const count = cursor.v === 2 ? cursor.totalSteps : cursor.stepCount
    if (typeof count !== 'number' || !Number.isSafeInteger(count) || count < 0) return null
    return { current: cursor.v === 2, hasSteps: count > 0 }
  } catch {
    return null
  }
}

async function readConversationDb(
  file: string,
  agentId: AgentId,
  sessionId: string,
  project: string | null,
  fallbackAt: number,
  previous: string | null,
  options?: UsageRowBuildOptions,
): Promise<{
  rows: UsageRow[]
  state: string
  hasSteps: boolean
  totals: TokenTotals | null
} | null> {
  const normCid = sessionId.toLowerCase()
  const scan = resolveStatsKernel().usageReadAgyConversation({
    file,
    agentId,
    sessionId: normCid,
    project,
    fallbackAt,
    previous,
    source: options?.source ?? null,
    keyPrefix: options ? subagentKeyPrefix(agentId, normCid) : null,
    summarize: options !== undefined,
    customKeys: options?.keyOf !== undefined,
  })
  // Only a failed SQLite read may select a different source. Errors in
  // caller-supplied keys or aggregation must remain visible to the caller.
  const result = options?.allowTranscriptFallback ? await scan.catch(() => null) : await scan
  if (!result) return null
  const usage = result.steps
    ? dedupeStepsAndSummarize(result.steps, agentId, normCid, project, options)
    : { rows: result.usage.rows.map((row) => fromNativeUsageRow(row)), totals: result.usage.totals }
  return { ...usage, state: result.state, hasSteps: result.hasSteps }
}

function isResolvedUsageModel(model: string | null): model is string {
  return Boolean(model && !isAgyPlaceholderModel(model))
}

function dedupeStepsAndSummarize(
  steps: readonly ExtractedStep[],
  agentId: AgentId,
  normCid: string,
  project: string | null,
  options?: UsageRowBuildOptions,
): { rows: UsageRow[]; totals: TokenTotals | null } {
  const keyOf = options?.keyOf
  const keyed = keyOf
    ? steps.map((step) => ({ ...step, key: keyOf(normCid, step.stepIndex) }))
    : steps
  return dedupeAntigravityRowsNative(
    keyed,
    agentId,
    normCid,
    project,
    options?.source,
    subagentKeyPrefix(agentId, normCid),
  )
}

/** Incremental cursor state persisted in `FileCursor.state` for `transcript.jsonl` fallback. */
interface TranscriptCursorState {
  v: 1
  nextLineIndex: number
  lastResolvedModel: string | null
  hasUnresolved: boolean
}

function parseTranscriptCursorState(raw: string | null | undefined): TranscriptCursorState | null {
  if (!raw) return null
  try {
    const parsed = JSON.parse(raw) as unknown
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null
    const obj = parsed as Record<string, unknown>
    if (obj.v !== 1) return null
    if (
      typeof obj.nextLineIndex !== 'number' ||
      !Number.isInteger(obj.nextLineIndex) ||
      obj.nextLineIndex < 0
    ) {
      return null
    }
    if (obj.lastResolvedModel !== null && typeof obj.lastResolvedModel !== 'string') {
      return null
    }
    const lastResolvedModel =
      typeof obj.lastResolvedModel === 'string' && isResolvedUsageModel(obj.lastResolvedModel)
        ? obj.lastResolvedModel
        : null
    return {
      v: 1,
      nextLineIndex: obj.nextLineIndex,
      lastResolvedModel,
      hasUnresolved: obj.hasUnresolved === true,
    }
  } catch {
    return null
  }
}

async function readTranscriptSteps(
  file: string,
  normCid: string,
  cursor: FileCursor | null,
  signal?: AbortSignal,
): Promise<{
  steps: ExtractedStep[]
  nextLineIndex: number
  seedPrevModel: string | null
  prevHasUnresolved: boolean
  resumed: boolean
  logSize: number
  mtimeNs: bigint
  offset: number
  tail: number | null
}> {
  const prevState =
    cursor && cursor.offset > 0 && cursor.tail !== null
      ? parseTranscriptCursorState(cursor.state)
      : null
  const resumeParams =
    cursor !== null && cursor.offset > 0 && cursor.tail !== null && prevState !== null
      ? {
          cursorOffset: cursor.offset,
          cursorTail: cursor.tail,
          initialLineIndex: prevState.nextLineIndex,
        }
      : null
  const scanned = await scanAntigravityTranscriptNative(
    {
      path: file,
      sessionId: normCid,
      ...(resumeParams ?? {}),
    },
    signal,
  )
  const resumed = resumeParams !== null && scanned.resumed && prevState !== null

  return {
    steps: scanned.steps,
    nextLineIndex: scanned.nextLineIndex,
    seedPrevModel: resumed ? prevState.lastResolvedModel : null,
    prevHasUnresolved: resumed ? prevState.hasUnresolved : false,
    resumed,
    logSize: scanned.size,
    mtimeNs: scanned.mtimeNs,
    offset: scanned.offset,
    tail: scanned.tail,
  }
}

async function readTranscriptFallback(
  item: PendingTranscript,
  project: string | null,
  signal: AbortSignal,
): Promise<{ rows: UsageRow[]; cursor: FileCursor }> {
  const normCid = item.sessionId.toLowerCase()
  const read = await readTranscriptSteps(item.file, normCid, item.cursor, signal)
  let built = buildAntigravityStepRowsNative(
    read.steps,
    item.agentId,
    normCid,
    project,
    read.seedPrevModel,
  )
  let nextLineIndex = read.nextLineIndex
  let offset = read.offset
  let tail = read.tail
  let size = read.logSize
  let mtimeNs = read.mtimeNs
  let lastResolvedModel = built.lastResolvedModel ?? read.seedPrevModel
  let hasUnresolved = read.prevHasUnresolved || built.hasUnresolved

  // Backfill earlier unresolved steps when a later incremental chunk yields a resolved model.
  if (read.resumed && read.prevHasUnresolved && built.lastResolvedModel !== null) {
    const full = await scanAntigravityTranscriptNative(
      { path: item.file, sessionId: normCid },
      signal,
    )
    built = buildAntigravityStepRowsNative(full.steps, item.agentId, normCid, project, null)
    nextLineIndex = full.nextLineIndex
    offset = full.offset
    tail = full.tail
    size = full.size
    mtimeNs = full.mtimeNs
    lastResolvedModel = built.lastResolvedModel
    hasUnresolved = built.hasUnresolved
  }

  const nextState: TranscriptCursorState = {
    v: 1,
    nextLineIndex,
    lastResolvedModel,
    hasUnresolved,
  }

  return {
    rows: built.rows,
    cursor: {
      id: item.file,
      agentId: item.agentId,
      size,
      mtimeNs,
      offset,
      tail,
      state: JSON.stringify(nextState),
    },
  }
}

export interface AntigravitySessionUsageSource {
  kind: 'db' | 'transcript'
  appDataDir: string
  file: string
  statSig: string
}

export interface ReadAntigravitySessionUsageOptions {
  agentId: AgentId
  sessionId: string
  project: string | null
  home: string
  appDataDir?: string | null
  platform?: Platform
  source?: UsageSource
  keyOf?: (normCid: string, stepIndex: number) => string
  signal?: AbortSignal
}

export interface AntigravitySessionUsageResult {
  kind: 'db' | 'transcript'
  appDataDir: string
  file: string
  statSig: string
  rows: UsageRow[]
  totals: TokenTotals | null
}

function candidateAppDataDirs(preferred?: string | null): string[] {
  const dirs: string[] = []
  if (preferred && isSafeAgyAppDataDir(preferred)) dirs.push(preferred)
  for (const dir of AGY_APP_DATA_DIRS) {
    if (!dirs.includes(dir)) dirs.push(dir)
  }
  return dirs
}

const noopLog: ScanContext['log'] = () => {}

/** Lock-free probe of the active usage source file and composite stat signature for one session. */
export async function probeAntigravitySessionUsageSource(options: {
  sessionId: string
  home: string
  appDataDir?: string | null
}): Promise<AntigravitySessionUsageSource | null> {
  const probed = await probeAntigravitySessionSourceNative(
    options.sessionId,
    options.home,
    options.appDataDir,
  )
  if (!probed) return null
  return {
    kind: probed.kind === 'transcript' ? 'transcript' : 'db',
    appDataDir: probed.appDataDir,
    file: probed.file,
    statSig: probed.statSig,
  }
}

/**
 * Reads all model request usage rows belonging to one Antigravity session (such as a subagent),
 * preferring `conversations/<id>.db` and falling back to `transcript.jsonl`.
 */
export async function readAntigravitySessionUsage(
  options: ReadAntigravitySessionUsageOptions,
): Promise<AntigravitySessionUsageResult | null> {
  if (!isSafeAgySessionId(options.sessionId)) return null
  if (options.signal?.aborted) return null
  const platform = options.platform ?? process.platform
  const source = options.source ?? 'kettu'
  const normCid = options.sessionId.toLowerCase()
  const geminiDir = path.join(options.home, '.gemini')
  const buildOptions: UsageRowBuildOptions = {
    source,
    keyOf: options.keyOf,
    allowTranscriptFallback: true,
  }

  const resolveProject = async (root: string): Promise<string | null> => {
    if (options.project !== null) return options.project
    const map = await readWorkspaceMap([root], platform, noopLog).catch(
      () => new Map<string, string>(),
    )
    return map.get(normCid) ?? null
  }

  for (const appDataDir of candidateAppDataDirs(options.appDataDir)) {
    if (options.signal?.aborted) return null
    const root = path.join(geminiDir, appDataDir)

    const dbFile = path.join(root, 'conversations', `${options.sessionId}.db`)
    if (isSqliteReadyForRead(dbFile)) {
      const info = await statSqliteWithWal(dbFile).catch(() => null)
      if (info) {
        const project = await resolveProject(root)
        const fallbackAt = Number(info.mtimeNs / 1_000_000n)
        const read = await readConversationDb(
          dbFile,
          options.agentId,
          options.sessionId,
          project,
          fallbackAt,
          null,
          buildOptions,
        )
        if (options.signal?.aborted) return null
        if (read?.rows.length) {
          return {
            kind: 'db',
            appDataDir,
            file: dbFile,
            statSig: sqliteWalStatSignature(info),
            rows: read.rows,
            totals: read.totals,
          }
        }
      }
    }

    const transcriptFile = path.join(
      root,
      'brain',
      options.sessionId,
      '.system_generated',
      'logs',
      'transcript.jsonl',
    )
    const trStat = await stat(transcriptFile, { bigint: true }).catch(() => null)
    if (trStat?.isFile()) {
      const size = Number(trStat.size)
      if (size > 0) {
        // Another app data root may hold a readable copy of this transcript.
        const read = await readTranscriptSteps(transcriptFile, normCid, null, options.signal).catch(
          () => null,
        )
        if (options.signal?.aborted) return null
        if (read && read.steps.length > 0) {
          const project = await resolveProject(root)
          const { rows, totals } = dedupeStepsAndSummarize(
            read.steps,
            options.agentId,
            normCid,
            project,
            buildOptions,
          )
          if (rows.length > 0) {
            return {
              kind: 'transcript',
              appDataDir,
              file: transcriptFile,
              statSig: `${size}:${trStat.mtimeNs.toString()}`,
              rows,
              totals,
            }
          }
        }
      }
    }
  }

  return null
}

const failed = new FailedReads()

export const antigravityReader: LogReader = {
  agentId: AGENT_ID,

  locations(env, home, platform = process.platform, extraPaths) {
    const p = pathModule(platform)
    const roots = discoverAntigravityRootsSyncNative(
      buildRootsInput(env, home, platform, extraPaths),
    )
    const existing = roots
      .map((entry) => p.join(entry.root, 'conversations'))
      .filter((dir) => existsSync(dir))
    if (existing.length > 0) return existing
    const base = geminiBaseDir(env, home, platform)
    return [
      p.join(base, DEFAULT_AGY_APP_DATA_DIR, 'conversations'),
      p.join(base, IDE_AGY_APP_DATA_DIR, 'conversations'),
    ]
  },

  async scan(context) {
    const roots: NativeAgyProductRoot[] = await discoverAntigravityRootsNative(
      buildRootsInput(context.env, context.home, context.platform, context.extraPaths),
    )
    const discovered = await discoverAntigravitySourcesNative(roots)
    for (const warning of discovered.warnings) context.log('warn', warning)

    const pendingDbs: PendingDb[] = []
    const dbSessionsWithUsage = new Set<string>()

    // 1. Filter discovered ready conversations/*.db files against cursors.
    for (const entry of discovered.dbs) {
      const agentId = entry.agentId as AgentId
      const mtimeNs = BigInt(entry.mtimeNs)
      const cursor = context.cursor(entry.file)
      // Ignore stale cursors when directory ownership moved to another agentId.
      const effectiveCursor = cursor && cursor.agentId === agentId ? cursor : null
      const progress = conversationProgress(effectiveCursor?.state)
      if (
        (progress?.current && unchanged(effectiveCursor, entry.size, mtimeNs)) ||
        failed.waits(entry.file, { size: entry.size, mtimeNs })
      ) {
        if (progress?.hasSteps) dbSessionsWithUsage.add(entry.sessionId)
        continue
      }
      pendingDbs.push({
        kind: 'db',
        agentId,
        file: entry.file,
        sessionId: entry.sessionId,
        stat: { size: entry.size, mtimeNs, bytes: entry.bytes },
        cursor: effectiveCursor,
      })
    }

    const workspaces =
      pendingDbs.length > 0
        ? await readWorkspaceMap(
            roots.map((entry) => entry.root),
            context.platform,
            context.log,
          )
        : null

    if (pendingDbs.length > 0) {
      context.plan(
        pendingDbs.length,
        pendingDbs.reduce((sum, item) => sum + item.stat.bytes, 0),
      )
      for (const item of pendingDbs) {
        if (context.signal.aborted) break
        const project = workspaces?.get(item.sessionId) ?? null
        let read: Awaited<ReturnType<typeof readConversationDb>> = null
        try {
          const fallbackAt = Number(item.stat.mtimeNs / 1_000_000n)
          read = await readConversationDb(
            item.file,
            item.agentId,
            item.sessionId,
            project,
            fallbackAt,
            item.cursor?.state ?? null,
          )
          if (read !== null) {
            if (read.hasSteps) {
              dbSessionsWithUsage.add(item.sessionId)
            }
            context.commit(read.rows, {
              id: item.file,
              agentId: item.agentId,
              size: item.stat.size,
              mtimeNs: item.stat.mtimeNs,
              offset: item.stat.size,
              tail: null,
              state: read.state,
            })
          } else if (!context.signal.aborted) {
            await failed.add(item.file, new Error('not readable'), item.stat)
          }
        } catch (error) {
          if (!context.signal.aborted) await failed.add(item.file, error, item.stat)
          if (!isMissing(error) && !context.signal.aborted) {
            context.log('warn', `Could not read ${item.file}: ${(error as Error).message}`)
          }
        }
        if (!read && conversationProgress(item.cursor?.state)?.hasSteps) {
          dbSessionsWithUsage.add(item.sessionId)
        }
        context.done(item.stat.bytes)
        // Yield between conversation DBs so the usage worker stays responsive to live summary queries.
        await new Promise<void>((resolve) => setImmediate(resolve))
      }
    }

    // 2. Fall back to brain/<id>/.system_generated/logs/transcript.jsonl for sessions without DB usage.
    const pendingTranscripts: PendingTranscript[] = []
    for (const entry of discovered.transcripts) {
      if (context.signal.aborted) break
      if (dbSessionsWithUsage.has(entry.sessionId)) continue
      const agentId = entry.agentId as AgentId
      const mtimeNs = BigInt(entry.mtimeNs)
      const cursor = context.cursor(entry.file)
      const effectiveCursor = cursor && cursor.agentId === agentId ? cursor : null
      const prevState = parseTranscriptCursorState(effectiveCursor?.state)
      if (unchanged(effectiveCursor, entry.size, mtimeNs) && prevState !== null) continue
      if (failed.waits(entry.file, { size: entry.size, mtimeNs })) continue
      const bytes =
        effectiveCursor && effectiveCursor.offset <= entry.size && prevState !== null
          ? entry.size - effectiveCursor.offset
          : entry.size
      pendingTranscripts.push({
        kind: 'transcript',
        agentId,
        file: entry.file,
        sessionId: entry.sessionId,
        size: entry.size,
        mtimeNs,
        bytes,
        cursor: effectiveCursor,
      })
    }

    if (!discovered.foundAnyRoot) return false
    if (pendingTranscripts.length === 0) return true

    const transcriptWorkspaces =
      workspaces ??
      (await readWorkspaceMap(
        roots.map((entry) => entry.root),
        context.platform,
        context.log,
      ))

    context.plan(
      pendingTranscripts.length,
      pendingTranscripts.reduce((sum, item) => sum + item.bytes, 0),
    )
    for (const item of pendingTranscripts) {
      if (context.signal.aborted) break
      const project = transcriptWorkspaces.get(item.sessionId) ?? null
      try {
        const { rows, cursor } = await readTranscriptFallback(item, project, context.signal)
        if (!context.signal.aborted) context.commit(rows, cursor)
      } catch (error) {
        if (!context.signal.aborted) await failed.add(item.file, error, item)
        if (!isMissing(error) && !context.signal.aborted) {
          context.log('warn', `Could not read ${item.file}: ${(error as Error).message}`)
        }
      }
      context.done(item.bytes)
      await new Promise<void>((resolve) => setImmediate(resolve))
    }

    return true
  },
}
