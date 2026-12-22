// Codex's usage from its rollout logs. The native host kernel decodes rollouts, computes
// running-total deltas, and matches replayed fork history; this module discovers rollouts,
// resolves parent timelines and continuation baselines, tracks deferrals, and commits rows.
// Ported from cc-switch, https://github.com/farion1231/cc-switch/blob/7da2553/src-tauri/src/services/session_usage_codex.rs
// Copyright (c) 2025 Jason Young. MIT License.

import type { Dirent } from 'node:fs'
import { readdir, stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import { getEnv } from '../../find-command'
import { unchanged } from '../lines'
import type { LogReader, ScanContext } from '../model'
import {
  type NativeCodexTokens,
  scanCodexRolloutNative,
  scanCodexTimelineNative,
} from '../native-records'

type Json = Record<string, unknown>

type Tokens = NativeCodexTokens

const STATE_VERSION = 2

interface Rollout {
  path: string
  /** The file name without `.zst`: the cursor id, the same when Codex compresses or archives it. */
  name: string
  rolloutId: string
  /** The thread id before `_` in a page's name, `<thread>_<rollout>`. */
  leadingId: string | null
  compressed: boolean
  size: number
  mtimeNs: bigint
  ino: bigint
}

interface Timeline {
  events: { at: bigint; sig: string }[]
  maxAt: bigint | null
  /** A token count without a time, which leaves a fork's cutoff undecidable. */
  untimed: boolean
  highWater: Tokens | null
}

interface Scan {
  readonly agentId: AgentId
  readonly ctx: ScanContext
  readonly index: ReadonlyMap<string, readonly Rollout[]>
  timeline(file: Rollout): Promise<Timeline>
}

/** A rollout that cannot be read correctly yet; it is tried again at a later scan. */
class Deferral extends Error {
  /** Thread ids whose files decide the outcome; null to try again at every scan. */
  readonly deps: readonly (string | null)[] | null

  constructor(reason: string, deps: readonly (string | null)[] | null) {
    super(reason)
    this.deps = deps
  }
}

interface Deferred {
  size: number
  mtimeNs: bigint
  ino: bigint
  deps: readonly (string | null)[]
  fingerprint: string
}

function codexCursorId(agentId: AgentId, fileName: string): string {
  return agentId === 'codex' ? fileName : `${agentId}:${fileName}`
}

function resolveExtraCodexRoots(
  extraPaths: readonly string[] | undefined,
  home: string,
  platform: Platform,
): { homes: string[]; directDirs: string[] } {
  const p = platform === 'win32' ? path.win32 : path.posix
  const homes: string[] = []
  const directDirs: string[] = []
  for (const raw of extraPaths ?? []) {
    const trimmed = raw.trim()
    if (!trimmed) continue
    const resolved = p.resolve(home, trimmed)
    const base = p.basename(resolved)
    if (base === 'sessions' || base === 'archived_sessions') {
      directDirs.push(resolved)
    } else {
      homes.push(resolved)
    }
  }
  return { homes, directDirs }
}

export function createCodexReader(agentId: AgentId = 'codex'): LogReader {
  // A deferred rollout is read again only once it or the files it waits on change.
  const deferred = new Map<string, Deferred>()
  return {
    agentId,
    locations: (env, home, platform = process.platform, extraPaths) => {
      const p = platform === 'win32' ? path.win32 : path.posix
      const root = codexHome(env, home, platform)
      const list = [p.join(root, 'sessions'), p.join(root, 'archived_sessions')]
      const extra = resolveExtraCodexRoots(extraPaths, home, platform)
      for (const h of extra.homes) {
        list.push(p.join(h, 'sessions'), p.join(h, 'archived_sessions'))
      }
      for (const d of extra.directDirs) list.push(d)
      return [...new Set(list)]
    },
    forAgent: (id) => createCodexReader(id),
    async scan(ctx) {
      const root = codexHome(ctx.env, ctx.home, ctx.platform)
      const extra = resolveExtraCodexRoots(ctx.extraPaths, ctx.home, ctx.platform)
      const allFiles: Rollout[] = []
      let foundAny = false
      const primary = await listRollouts(root, ctx)
      if (primary) {
        foundAny = true
        allFiles.push(...primary)
      }
      for (const h of extra.homes) {
        const listed = await listRollouts(h, ctx)
        if (listed) {
          foundAny = true
          allFiles.push(...listed)
        }
      }
      for (const dir of extra.directDirs) {
        const listed = await listRolloutsInDir(dir, ctx)
        if (listed) {
          foundAny = true
          allFiles.push(...listed)
        }
      }
      if (!foundAny) return false
      const files = allFiles
      const index = indexRollouts(files)
      const listed = new Set(files.map((file) => file.path))
      for (const key of deferred.keys()) if (!listed.has(key)) deferred.delete(key)

      const toRead = pickRollouts(files).filter((file) => {
        const rawCursor = ctx.cursor(codexCursorId(agentId, file.name))
        const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
        if (unchanged(cursor, file.size, file.mtimeNs) && hasCurrentState(cursor?.state ?? null)) {
          return false
        }
        const memo = deferred.get(file.path)
        return !(
          memo &&
          memo.size === file.size &&
          memo.mtimeNs === file.mtimeNs &&
          memo.ino === file.ino &&
          memo.fingerprint === fingerprint(index, memo.deps)
        )
      })
      ctx.plan(
        toRead.length,
        toRead.reduce((sum, file) => sum + file.size, 0),
      )

      const timelines = new Map<string, Promise<Timeline>>()
      const scan: Scan = {
        agentId,
        ctx,
        index,
        timeline(file) {
          let timeline = timelines.get(file.path)
          if (!timeline) {
            timeline = loadTimeline(file.path, ctx.signal)
            timelines.set(file.path, timeline)
          }
          return timeline
        },
      }
      for (const file of toRead) {
        ctx.signal.throwIfAborted()
        try {
          await readRollout(file, scan)
          deferred.delete(file.path)
        } catch (error) {
          // An abort while reading a parent or an earlier page is no reason to defer the file.
          if (ctx.signal.aborted) throw error
          if (error instanceof Deferral) {
            if (error.deps) {
              const { size, mtimeNs, ino } = file
              const memo = { size, mtimeNs, ino, deps: error.deps }
              deferred.set(file.path, { ...memo, fingerprint: fingerprint(index, error.deps) })
            } else deferred.delete(file.path)
            ctx.log('info', `Codex rollout ${file.path} is left for a later scan: ${error.message}`)
          } else ctx.log('warn', `Cannot read Codex rollout ${file.path}: ${message(error)}`)
        }
        ctx.done(file.size)
      }
      return true
    },
  }
}

export const codexReader: LogReader = createCodexReader()

export function codexHome(
  env: ScanContext['env'],
  home: string,
  platform: Platform = process.platform,
): string {
  const p = platform === 'win32' ? path.win32 : path.posix
  const value = getEnv(env, 'CODEX_HOME', platform)?.trim()
  return value ? p.resolve(home, value) : p.join(home, '.codex')
}

// Finding the rollouts

/** sessions/YYYY/MM/DD */
const SESSION_LEVELS = 3

/** Every rollout under one direct sessions folder; null when the folder does not exist. */
async function listRolloutsInDir(dir: string, ctx: ScanContext): Promise<Rollout[] | null> {
  const root = await rootEntries(dir)
  if (!root) return null
  const paths: string[] = []
  await addEntries(root, SESSION_LEVELS, paths, ctx)
  paths.sort()
  const all = new Set(paths)
  const kept = paths.filter((file) => !file.endsWith('.zst') || !all.has(file.slice(0, -4)))
  const stats = await Promise.all(
    kept.map((file) =>
      stat(file, { bigint: true }).then(
        (info) => info,
        () => null,
      ),
    ),
  )
  const files: Rollout[] = []
  kept.forEach((file, i) => {
    const info = stats[i]
    const name = rolloutName(path.basename(file))
    const rolloutId = name && trailingId(name)
    if (!info?.isFile() || !name || !rolloutId) return
    files.push({
      path: file,
      name,
      rolloutId,
      leadingId: leadingId(name),
      compressed: file.endsWith('.zst'),
      size: Number(info.size),
      mtimeNs: info.mtimeNs,
      ino: info.ino,
    })
  })
  return files
}

/** Every rollout under `sessions` and `archived_sessions`; null when neither folder exists. */
async function listRollouts(root: string, ctx: ScanContext): Promise<Rollout[] | null> {
  const paths: string[] = []
  const sessions = await rootEntries(path.join(root, 'sessions'))
  const archived = await rootEntries(path.join(root, 'archived_sessions'))
  if (!sessions && !archived) return null
  if (sessions) await addEntries(sessions, SESSION_LEVELS, paths, ctx)
  if (archived) await addEntries(archived, 0, paths, ctx)
  paths.sort()
  // While Codex compresses or inflates a rollout both forms exist; the plain one is the newer.
  const all = new Set(paths)
  const kept = paths.filter((file) => !file.endsWith('.zst') || !all.has(file.slice(0, -4)))
  const stats = await Promise.all(
    kept.map((file) =>
      stat(file, { bigint: true }).then(
        (info) => info,
        () => null,
      ),
    ),
  )
  const files: Rollout[] = []
  kept.forEach((file, i) => {
    const info = stats[i]
    const name = rolloutName(path.basename(file))
    const rolloutId = name && trailingId(name)
    if (!info?.isFile() || !name || !rolloutId) return
    files.push({
      path: file,
      name,
      rolloutId,
      leadingId: leadingId(name),
      compressed: file.endsWith('.zst'),
      size: Number(info.size),
      mtimeNs: info.mtimeNs,
      ino: info.ino,
    })
  })
  return files
}

async function rootEntries(dir: string): Promise<{ dir: string; entries: Dirent[] } | null> {
  try {
    return { dir, entries: await readdir(dir, { withFileTypes: true }) }
  } catch (error) {
    if (isMissing(error)) return null
    throw error
  }
}

async function addEntries(
  { dir, entries }: { dir: string; entries: Dirent[] },
  levels: number,
  paths: string[],
  ctx: ScanContext,
): Promise<void> {
  await Promise.all(
    entries.map(async (entry) => {
      const full = path.join(dir, entry.name)
      const isDir = entry.isSymbolicLink()
        ? await stat(full).then(
            (info) => info.isDirectory(),
            () => false,
          )
        : entry.isDirectory()
      if (!isDir) {
        if (rolloutName(entry.name)) paths.push(full)
        return
      }
      if (levels <= 0) return
      try {
        const children = await readdir(full, { withFileTypes: true })
        await addEntries({ dir: full, entries: children }, levels - 1, paths, ctx)
      } catch (error) {
        if (!isMissing(error)) ctx.log('warn', `Cannot list ${full}: ${message(error)}`)
      }
    }),
  )
}

/** One file per rollout name: copies left in both folders would otherwise share one cursor. */
function pickRollouts(files: readonly Rollout[]): Rollout[] {
  const picked = new Map<string, Rollout>()
  for (const file of files) {
    const other = picked.get(file.name)
    if (
      !other ||
      (other.compressed && !file.compressed) ||
      (other.compressed === file.compressed && file.mtimeNs > other.mtimeNs)
    ) {
      picked.set(file.name, file)
    }
  }
  return [...picked.values()].sort((a, b) => compare(a.path, b.path))
}

/** The files of each thread id: a page `<thread>_<rollout>` is listed under both ids. */
function indexRollouts(files: readonly Rollout[]): Map<string, Rollout[]> {
  const index = new Map<string, Rollout[]>()
  const add = (id: string, file: Rollout) => {
    const list = index.get(id)
    if (list) list.push(file)
    else index.set(id, [file])
  }
  for (const file of files) {
    add(file.rolloutId, file)
    if (file.leadingId && file.leadingId !== file.rolloutId) add(file.leadingId, file)
  }
  return index
}

function fingerprint(
  index: ReadonlyMap<string, readonly Rollout[]>,
  ids: readonly (string | null)[],
): string {
  return ids
    .map((id) =>
      (id === null ? [] : (index.get(id) ?? []))
        .map((file) => `${file.path}\0${file.size}\0${file.mtimeNs}\0${file.ino}`)
        .join('\n'),
    )
    .join('\t')
}

/** The cursor id of a rollout's file name, or null when it is not one. */
function rolloutName(fileName: string): string | null {
  const name = fileName.endsWith('.jsonl.zst') ? fileName.slice(0, -4) : fileName
  return name.startsWith('rollout-') && name.endsWith('.jsonl') && trailingId(name) ? name : null
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

function trailingId(name: string): string | null {
  const id = name.slice(0, -'.jsonl'.length).slice(-36)
  return UUID.test(id) ? id.toLowerCase() : null
}

function leadingId(name: string): string | null {
  const stem = name.slice(0, -'.jsonl'.length)
  if (stem.length < 73 || stem[stem.length - 37] !== '_') return null
  const id = stem.slice(-73, -37)
  return UUID.test(id) ? id.toLowerCase() : null
}

// Reading one rollout

async function readRollout(file: Rollout, scan: Scan): Promise<void> {
  const { agentId, ctx } = scan
  const cursorId = codexCursorId(agentId, file.name)
  const rawCursor = ctx.cursor(cursorId)
  const cursor = rawCursor && rawCursor.agentId === agentId ? rawCursor : null
  const outcome = await scanCodexRolloutNative(
    {
      path: file.path,
      agentId,
      rolloutId: file.rolloutId,
      ...(file.leadingId ? { leadingId: file.leadingId } : {}),
      ...(cursor && cursor.offset > 0 && cursor.tail !== null && cursor.state !== null
        ? { cursorOffset: cursor.offset, cursorTail: cursor.tail, cursorState: cursor.state }
        : {}),
    },
    {
      resolveBaseline: (info) => continuationBaseline(file, info, scan),
      resolveParentSignatures: (parentId, cutoff) => parentSignatures(parentId, cutoff, scan),
    },
    ctx.signal,
  )

  if (outcome.status === 'defer') {
    throw new Deferral(outcome.reason, outcome.deps)
  }

  ctx.commit(outcome.rows, {
    id: cursorId,
    agentId,
    size: outcome.size,
    mtimeNs: outcome.mtimeNs,
    offset: outcome.offset,
    tail: outcome.tail,
    state: outcome.stateJson,
  })
}

function hasCurrentState(text: string | null): boolean {
  if (!text) return false
  try {
    return asObject(JSON.parse(text))?.v === STATE_VERSION
  } catch {
    return false
  }
}

/**
 * The totals where the page before this one ended, for a page whose token counts carry no
 * `last` usage; without them its first total would count the whole thread again.
 */
async function continuationBaseline(
  file: Rollout,
  state: { threadId: string | null; historyBaseId: string | null },
  scan: Scan,
): Promise<Tokens | null> {
  const deps = [state.threadId, state.historyBaseId]
  const name = path.basename(file.path)
  const earlier = async (id: string): Promise<Tokens | null> => {
    for (const page of [...(scan.index.get(id) ?? [])].reverse()) {
      if (path.basename(page.path) >= name) continue
      let timeline: Timeline
      try {
        timeline = await scan.timeline(page)
      } catch (error) {
        throw new Deferral(`cannot read the page before it, ${page.path}: ${message(error)}`, deps)
      }
      if (timeline.highWater) return timeline.highWater
    }
    return null
  }
  const own = await earlier(state.threadId ?? '')
  if (own) return own
  if (state.historyBaseId !== null && state.historyBaseId !== state.threadId) {
    const base = await earlier(state.historyBaseId)
    if (base) return base
  }
  if (state.historyBaseId !== null) throw new Deferral('the page it continues is not on disk', deps)
  return null
}

// A fork's replayed history

/**
 * The parent's token events up to the fork's cutoff, its pages joined in order. Copies of one
 * rollout must agree, and the parent must have been written up to the cutoff.
 */
async function parentSignatures(parentId: string, cutoff: bigint, scan: Scan): Promise<string[]> {
  const deps = [parentId]
  const candidates = scan.index.get(parentId) ?? []
  if (candidates.length === 0) throw new Deferral(`its parent ${parentId} is not on disk`, deps)
  const ordered = [...candidates].sort((a, b) =>
    compare(path.basename(a.path), path.basename(b.path)),
  )
  const segments: { rolloutId: string; timeline: Timeline; maxAt: bigint | null }[] = []
  let untimed = false
  for (const candidate of ordered) {
    let timeline: Timeline
    try {
      timeline = await scan.timeline(candidate)
    } catch (error) {
      throw new Deferral(`cannot read its parent ${candidate.path}: ${message(error)}`, null)
    }
    untimed ||= timeline.untimed
    const copy = segments.find((segment) => segment.rolloutId === candidate.rolloutId)
    if (!copy) {
      segments.push({ rolloutId: candidate.rolloutId, timeline, maxAt: timeline.maxAt })
      continue
    }
    const a = before(copy.timeline, cutoff)
    const b = before(timeline, cutoff)
    if (a.length !== b.length || a.some((sig, i) => sig !== b[i])) {
      throw new Deferral(`the copies of its parent ${parentId} differ`, deps)
    }
    // Every copy must have reached the cutoff.
    copy.maxAt =
      copy.maxAt !== null && timeline.maxAt !== null
        ? copy.maxAt < timeline.maxAt
          ? copy.maxAt
          : timeline.maxAt
        : null
  }
  if (untimed) throw new Deferral(`its parent ${parentId} has a token count without a time`, deps)
  let reached: bigint | null = null
  for (const { maxAt } of segments)
    if (maxAt !== null && (reached === null || maxAt > reached)) reached = maxAt
  // A parent last written before the fork holds all it will ever hold up to it, as when a
  // finished thread is forked; cc-switch waits on such a fork forever.
  const settled = ordered.every((file) => file.mtimeNs < cutoff)
  if (!settled && (reached === null || reached < cutoff)) {
    throw new Deferral(`its parent ${parentId} has not been written up to the fork yet`, deps)
  }
  return segments.flatMap((segment) => before(segment.timeline, cutoff))
}

function before(timeline: Timeline, cutoff: bigint): string[] {
  return timeline.events.filter((event) => event.at <= cutoff).map((event) => event.sig)
}

/** A parent's token events and its latest time, read in full since times need not be in order. */
async function loadTimeline(file: string, signal: AbortSignal): Promise<Timeline> {
  const res = await scanCodexTimelineNative({ path: file }, signal)
  return {
    events: res.events.map((ev) => ({ at: BigInt(ev.atNs), sig: ev.sig })),
    maxAt: res.maxAtNs !== null ? BigInt(res.maxAtNs) : null,
    untimed: res.untimed,
    highWater: res.highWater,
  }
}

function asObject(value: unknown): Json | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Json)
    : null
}

function compare(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

function isMissing(error: unknown): boolean {
  const code = asObject(error)?.code
  return code === 'ENOENT' || code === 'ENOTDIR'
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
