// What prepared sessions need beside the session manager: the record that outlives a crash, and
// the watch on the agent's settings that replaces a prepared session when they change.

import { createHash } from 'node:crypto'
import { readFileSync, statSync, watch, type FSWatcher, type Stats } from 'node:fs'
import { readFile, stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import { harnessOf, isAgentId, type AgentId, type HarnessId } from '@shared/thread'
import { configLocations } from './agent-details'
import {
  NativeWatchSession,
  resolveNativeWatchKernel,
  type NativeWatchKernel,
  type NativeWatchTarget,
} from './native-watch'
import { openCodeUserWatchTargets } from './opencode/config-fingerprint'
import { pathKey } from './paths'
import { JsonFile, type LogFn } from './storage'

/** An agent's session opened for New session and neither adopted nor removed yet. */
export interface PreparedRecord {
  agentId: AgentId
  acpSessionId: string
  cwd: string
}

export interface PreparedFile {
  version: 1
  sessions: PreparedRecord[]
}

export function parsePreparedFile(data: Record<string, unknown>): PreparedFile | string {
  if (!Array.isArray(data.sessions)) return 'sessions is not an array'
  const sessions = data.sessions.flatMap((item): PreparedRecord[] => {
    if (typeof item !== 'object' || item === null) return []
    const { agentId, acpSessionId, cwd } = item as Record<string, unknown>
    if (!isAgentId(agentId)) return []
    if (typeof acpSessionId !== 'string' || typeof cwd !== 'string') return []
    return [{ agentId, acpSessionId, cwd }]
  })
  return { version: 1, sessions }
}

export function preparedFile(userDataPath: string, log: LogFn): JsonFile<PreparedFile> {
  return new JsonFile<PreparedFile>({
    file: path.join(userDataPath, 'state', 'prepared-sessions.json'),
    version: 1,
    migrations: {},
    parse: parsePreparedFile,
    empty: () => ({ version: 1, sessions: [] }),
    log,
  })
}

/**
 * The prepared sessions an agent holds, written as each opens and goes, so a host that starts
 * after a crash removes those its predecessor left.
 */
export class PreparedRecords {
  private readonly current: PreparedRecord[] = []
  private leftovers: PreparedRecord[] = []
  private readonly taken = new Set<AgentId>()

  constructor(private readonly file: JsonFile<PreparedFile> | null) {}

  async load(): Promise<void> {
    if (!this.file) return
    this.leftovers = (await this.file.load()).sessions
  }

  flush(): Promise<void> {
    return this.file?.flush() ?? Promise.resolve()
  }

  add(record: PreparedRecord): void {
    this.current.push(record)
    this.save()
  }

  remove(agentId: AgentId, acpSessionId: string): void {
    const at = this.current.findIndex(
      (r) => r.agentId === agentId && r.acpSessionId === acpSessionId,
    )
    const left = this.leftovers.findIndex(
      (r) => r.agentId === agentId && r.acpSessionId === acpSessionId,
    )
    if (at >= 0) this.current.splice(at, 1)
    if (left >= 0) this.leftovers.splice(left, 1)
    if (at >= 0 || left >= 0) this.save()
  }

  /** What an earlier host left of the agent's, handed out once; `remove` drops each that went. */
  takeLeftovers(agentId: AgentId): PreparedRecord[] {
    if (this.taken.has(agentId)) return []
    this.taken.add(agentId)
    return this.leftovers.filter((r) => r.agentId === agentId)
  }

  private save(): void {
    this.file?.save({ version: 1, sessions: [...this.leftovers, ...this.current] })
  }
}

/** A folder to watch and the names in it whose change counts; other changes there are ignored. */
export interface WatchTarget {
  dir: string
  names: string[]
}

// Extra files beside an agent's own settings file whose changes affect prepared session options.
const AGENT_SETTINGS_EXTRAS: Partial<Record<HarnessId, readonly string[]>> = {
  pi: ['models.json'],
}

// The project's own settings, by agent: each folder with the names in it that hold them.
const PROJECT_SETTINGS: Partial<Record<AgentId, { dir: string; names: string[] }[]>> = {
  'claude-code': [
    { dir: '', names: ['.claude'] },
    { dir: '.claude', names: ['settings.json', 'settings.local.json'] },
  ],
  codex: [
    { dir: '', names: ['.codex'] },
    { dir: '.codex', names: ['config.toml'] },
  ],
  opencode: [
    { dir: '', names: ['opencode.json', 'opencode.jsonc', '.opencode'] },
    { dir: '.opencode', names: ['opencode.json', 'opencode.jsonc'] },
  ],
  pi: [
    { dir: '', names: ['.pi'] },
    { dir: '.pi', names: ['settings.json'] },
  ],
  'fake-agent': [{ dir: '', names: ['.fake-agent.json'] }],
}

/**
 * The folders whose change can change what an agent reports for a session in `folder`: the one
 * that holds the agent's own settings file, and the project's. Watching a folder rather than the
 * file catches a file that a tool replaces instead of writing.
 */
export function settingsTargets(
  agentId: AgentId,
  folder: string,
  getEnv: (name: string) => string | undefined,
  home: string,
  platform: Platform,
  chosen: string | null = null,
): WatchTarget[] {
  const p = platform === 'win32' ? path.win32 : path.posix
  const targets = new Map<string, WatchTarget>()
  const add = (dir: string, names: string[]): void => {
    const key = pathKey(dir, platform)
    const known = targets.get(key)
    if (known) known.names = [...new Set([...known.names, ...names])]
    else targets.set(key, { dir, names })
  }
  // An added agent reads its own folder's settings, which `getEnv` or `chosen` moves, and the project's.
  const harness = harnessOf(agentId)
  if (harness === 'opencode') {
    for (const target of openCodeUserWatchTargets(getEnv, home, platform)) {
      add(target.dir, target.names)
    }
  } else {
    const settings = configLocations(harness, getEnv, home, platform, chosen).find(
      (l) => l.id === 'settings',
    )
    const extras = AGENT_SETTINGS_EXTRAS[harness] ?? []
    for (const file of settings?.candidates ?? [])
      add(p.dirname(file), [p.basename(file), ...extras])
  }
  for (const { dir, names } of PROJECT_SETTINGS[harness] ?? []) add(p.join(folder, dir), names)
  return [...targets.values()]
}

const MAX_SNAPSHOT_BYTES = 1024 * 1024

// On macOS, libuv starts fs.watch's FSEvents stream asynchronously on a background thread
// (especially right after closing an earlier watcher), so directory or file creations immediately
// after watch() can miss their initial event. Reconcile newly attached watchers shortly after
// startup to attach created subdirectories and catch missed tracked-file edits without firing on
// unchanged files.
const DARWIN_ATTACH_RECONCILE_DELAYS_MS = [50, 150] as const

interface AttachedWatcher {
  watcher: FSWatcher
  dev: number
  ino: number
}

function runtimePlatform(): Platform {
  if (process.platform === 'win32') return 'win32'
  if (process.platform === 'darwin') return 'darwin'
  return 'linux'
}

function matchesWatchName(names: readonly string[], name: string, platform: Platform): boolean {
  if (platform === 'win32') {
    const lower = name.toLowerCase()
    return names.some((candidate) => candidate.toLowerCase() === lower)
  }
  return names.includes(name)
}

function collectTrackedFiles(targets: readonly WatchTarget[], platform: Platform): string[] {
  const targetDirs = new Set(targets.map((target) => pathKey(path.resolve(target.dir), platform)))
  const files = new Map<string, string>()
  for (const target of targets) {
    for (const name of target.names) {
      const entry = path.join(target.dir, name)
      const key = pathKey(path.resolve(entry), platform)
      // Entries that only watch a nested settings directory (e.g. `.pi`, `.claude`, `.codex`,
      // `.opencode`) exist to detect that directory appearing; track the actual settings files
      // inside instead so lockfiles or unrelated sibling churn do not fire spurious rebuilds.
      if (targetDirs.has(key)) continue
      if (!files.has(key)) files.set(key, entry)
    }
  }
  return [...files.values()]
}

function snapshotError(error: unknown): string {
  const code = (error as NodeJS.ErrnoException).code
  return code === 'ENOENT' || code === 'ENOTDIR' ? 'missing' : `err:${code ?? 'unknown'}`
}

function snapshotStat(info: Stats): string {
  if (info.isFile()) return `stat:${info.size}:${info.mtimeMs}:${info.ctimeMs}`
  if (info.isDirectory()) return `dir:${info.dev}:${info.ino}:${info.mtimeMs}`
  return `other:${info.size}:${info.mtimeMs}`
}

function snapshotPath(file: string): string {
  let info: Stats
  try {
    info = statSync(file)
  } catch (error) {
    return snapshotError(error)
  }
  if (info.isFile() && info.size <= MAX_SNAPSHOT_BYTES) {
    try {
      return `file:${createHash('sha256').update(readFileSync(file)).digest('hex')}`
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code === 'ENOENT' || code === 'ENOTDIR') return 'missing'
    }
  }
  return snapshotStat(info)
}

async function snapshotPathAsync(file: string): Promise<string> {
  let info: Stats
  try {
    info = await stat(file)
  } catch (error) {
    return snapshotError(error)
  }
  if (info.isFile() && info.size <= MAX_SNAPSHOT_BYTES) {
    try {
      return `file:${createHash('sha256')
        .update(await readFile(file))
        .digest('hex')}`
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code === 'ENOENT' || code === 'ENOTDIR') return 'missing'
    }
  }
  return snapshotStat(info)
}

function watchSettingsNative(
  targets: readonly WatchTarget[],
  trackedFiles: readonly string[],
  initialSnapshot: string[],
  platform: Platform,
  changed: () => void,
  delayMs: number,
  log: (message: string) => void,
  kernel: NativeWatchKernel,
): () => void {
  if (targets.length === 0) return () => {}

  const targetDirs = new Set(targets.map((target) => pathKey(path.resolve(target.dir), platform)))
  const nativeTargets: NativeWatchTarget[] = targets.map((target, index) => ({
    id: String(index),
    path: target.dir,
    recursive: false,
    required: false,
    watchMissing: true,
  }))

  let lastSnapshot = initialSnapshot
  let timer: ReturnType<typeof setTimeout> | null = null
  let closed = false
  let checking = false
  let recheck = false

  const runCheck = async (): Promise<void> => {
    if (closed) return
    if (checking) {
      recheck = true
      return
    }
    checking = true
    try {
      do {
        recheck = false
        const next = await Promise.all(trackedFiles.map((file) => snapshotPathAsync(file)))
        if (closed) return
        if (next.some((value, index) => value !== lastSnapshot[index])) {
          lastSnapshot = next
          changed()
        }
      } while (recheck && !closed)
    } finally {
      checking = false
    }
  }

  const scheduleCheck = (): void => {
    if (closed) return
    if (timer) clearTimeout(timer)
    timer = setTimeout(() => {
      timer = null
      void runCheck()
    }, delayMs)
    timer.unref?.()
  }

  const reportError = (prefix: string, error: unknown): void => {
    const message = error instanceof Error ? error.message : String(error)
    log(`${prefix}: ${message}`)
  }

  const session = new NativeWatchSession({
    kernel,
    watch: { targets: nativeTargets },
    onTargetsUpdated: scheduleCheck,
    onEvent(event) {
      if (event.kind === 'error') {
        const message = event.message || 'Native filesystem watch failed'
        log(
          event.fatal
            ? `Stopped watching settings: ${message}`
            : `Could not watch settings: ${message}`,
        )
        if (event.fatal) session.close()
        if (event.rescan) scheduleCheck()
        return
      }
      if (event.rescan) log(event.message || 'Settings watch event queue overflowed')
      let refresh = event.rescan || event.truncated
      let matched = refresh
      for (const entry of event.entries) {
        // An empty path can mean a previously missing settings directory was created.
        if (!entry.path || !entry.targetId) {
          refresh = matched = true
          break
        }
        const target = targets[Number(entry.targetId)]
        if (!target || !matchesWatchName(target.names, entry.path, platform)) continue
        matched = true
        if (targetDirs.has(pathKey(path.resolve(target.dir, entry.path), platform))) {
          refresh = true
          break
        }
      }
      if (refresh) session.updateTargets(nativeTargets)
      if (matched) scheduleCheck()
    },
    onError: (error) => {
      reportError('Could not watch settings', error)
    },
  })

  void session.ready.then(
    () => {
      // Verify tracked files once after async open so edits made while starting are not missed.
      scheduleCheck()
    },
    (error: unknown) => {
      if (closed) return
      session.close()
      reportError('Could not watch settings', error)
    },
  )

  return () => {
    if (closed) return
    closed = true
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
    session.close()
  }
}

/**
 * Watches the targets and calls `changed` once, `delayMs` after the last change that alters a
 * tracked settings file. A folder that does not exist, or cannot be watched, is skipped until its
 * parent's watch sees it appear, then its own watcher is attached automatically.
 */
export function watchSettings(
  targets: readonly WatchTarget[],
  changed: () => void,
  delayMs: number,
  log: (message: string) => void,
  options?: { nativeWatch?: NativeWatchKernel; platform?: Platform },
): () => void {
  const platform = options?.platform ?? runtimePlatform()
  const trackedFiles = collectTrackedFiles(targets, platform)
  const snapshotAll = (): string[] => trackedFiles.map((file) => snapshotPath(file))
  let lastSnapshot = snapshotAll()

  const native = resolveNativeWatchKernel(options?.nativeWatch)
  if (native) {
    return watchSettingsNative(
      targets,
      trackedFiles,
      lastSnapshot,
      platform,
      changed,
      delayMs,
      log,
      native,
    )
  }

  const active = new Map<number, AttachedWatcher>()
  const loggedErrors = new Set<number>()
  let timer: ReturnType<typeof setTimeout> | null = null
  const startupTimers: Array<ReturnType<typeof setTimeout> | null> =
    DARWIN_ATTACH_RECONCILE_DELAYS_MS.map(() => null)
  let closed = false

  const closeTarget = (index: number): void => {
    const current = active.get(index)
    if (!current) return
    active.delete(index)
    current.watcher.close()
  }

  const checkSnapshot = (): void => {
    if (closed) return
    syncWatchers()
    const next = snapshotAll()
    const dirty = next.some((value, index) => value !== lastSnapshot[index])
    if (!dirty) return
    lastSnapshot = next
    changed()
  }

  const scheduleCheck = (): void => {
    if (closed) return
    if (timer) clearTimeout(timer)
    timer = setTimeout(() => {
      timer = null
      checkSnapshot()
    }, delayMs)
  }

  const scheduleDarwinReconcile = (): void => {
    if (closed || platform !== 'darwin') return
    DARWIN_ATTACH_RECONCILE_DELAYS_MS.forEach((reconcileDelayMs, slot) => {
      const prev = startupTimers[slot]
      if (prev) clearTimeout(prev)
      const handle = setTimeout(() => {
        startupTimers[slot] = null
        if (closed) return
        syncWatchers()
        if (timer) return
        const next = snapshotAll()
        if (next.some((value, index) => value !== lastSnapshot[index])) {
          scheduleCheck()
        }
      }, reconcileDelayMs)
      handle.unref?.()
      startupTimers[slot] = handle
    })
  }

  const attachTarget = (index: number, target: WatchTarget): boolean => {
    let info: Stats
    try {
      info = statSync(target.dir)
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code === 'ENOENT' || code === 'ENOTDIR') {
        closeTarget(index)
        loggedErrors.delete(index)
        return false
      }
      if (!loggedErrors.has(index)) {
        loggedErrors.add(index)
        log(`Could not watch ${target.dir}: ${(error as Error).message}`)
      }
      return false
    }
    if (!info.isDirectory()) {
      closeTarget(index)
      return false
    }
    const existing = active.get(index)
    if (existing) {
      if (info.ino === 0 || (existing.dev === info.dev && existing.ino === info.ino)) return false
      closeTarget(index)
    }
    try {
      const watcher = watch(target.dir, { persistent: false }, (_event, name) => {
        // Without a name, as some platforms report, any change checks the tracked snapshot.
        if (closed || (name !== null && !matchesWatchName(target.names, String(name), platform))) {
          return
        }
        syncWatchers()
        scheduleCheck()
      })
      watcher.on('error', (error) => {
        log(`Stopped watching ${target.dir}: ${error.message}`)
        if (active.get(index)?.watcher === watcher) closeTarget(index)
      })
      loggedErrors.delete(index)
      active.set(index, { watcher, dev: info.dev, ino: info.ino })
      return true
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code !== 'ENOENT' && code !== 'ENOTDIR' && !loggedErrors.has(index)) {
        loggedErrors.add(index)
        log(`Could not watch ${target.dir}: ${(error as Error).message}`)
      }
      return false
    }
  }

  const syncWatchers = (): void => {
    if (closed) return
    let attached = false
    for (let i = 0; i < targets.length; i++) {
      if (attachTarget(i, targets[i]!)) attached = true
    }
    if (attached) scheduleDarwinReconcile()
  }

  syncWatchers()

  return () => {
    closed = true
    if (timer) clearTimeout(timer)
    for (let i = 0; i < startupTimers.length; i++) {
      const handle = startupTimers[i]
      if (handle) {
        clearTimeout(handle)
        startupTimers[i] = null
      }
    }
    for (const index of [...active.keys()]) closeTarget(index)
  }
}
