// 监听仓库的 git 目录，在引用或暂存区发生变化时按防抖窗口通知调用方。

import type { FSWatcher } from 'node:fs'
import { basename, join } from 'node:path'
import { readdir } from 'node:fs/promises'
import {
  NativeWatchSession,
  resolveNativeWatchKernel,
  type NativeWatchEvent,
  type NativeWatchFilter,
  type NativeWatchKernel,
  type NativeWatchTarget,
} from '../native-watch'

import { watchUntilGone } from '../watch-until-gone'
import { isGone, REF_FOLDERS_MAX, RefFolders, tooMany } from './ref-folders'
import { RefPoll } from './ref-poll'

export type WatchFn = (
  path: string,
  options: { recursive?: boolean; persistent: boolean },
  listener: (event: string, filename: string | Buffer | null) => void,
) => FSWatcher

/** 一次 git 目录变更涉及的失效维度。 */
export interface GitDirChange {
  /** HEAD、refs、packed-refs、FETCH_HEAD、MERGE_HEAD、REBASE_HEAD、config 等引用/操作状态变化。 */
  refs: boolean
  /** index 或工作区暂存状态变化。 */
  worktree: boolean
}

export interface GitDirWatchOptions {
  gitDir: string
  /** 共享的 refs 与 config 目录；在 linked worktree 中与 `gitDir` 不同。 */
  commonDir: string
  /** 防抖静默时间（毫秒）。 */
  debounceMs?: number
  /** 连续突发事件的最长等待上报时间（毫秒）。 */
  maxWaitMs?: number
  /** 防抖前即时回调，用于第一时间推进缓存纪元避免窗口期内读脏。 */
  onDirty?(change: GitDirChange): void
  /** 每批相关变更防抖完成后调用一次，或 watcher 失败时调用一次。 */
  onChange(change?: GitDirChange): void
  onError(error: Error): void
  nativeWatch?: NativeWatchKernel
  watch?: WatchFn
  /** How often to look while nothing can be watched. */
  pollMs?: number
  /** How many folders of refs are watched one by one at most. */
  maxRefFolders?: number
}

export interface GitDirWatch {
  /** `polling` looks now and then, since the system cannot watch all that is needed. */
  readonly mode: 'recursive' | 'fallback' | 'polling'
  /** Whether a change is told at once, so that what was read before is still right. */
  readonly alive: boolean
  /** Whether changes are told at all, if late; once false the caller starts a new watch. */
  readonly open: boolean
  /** Tries to watch again while it only polls. */
  retry(): Promise<void>
  close(): void
}

const NATIVE_GIT_COALESCE_MS = 0
const DEBOUNCE_MS = 300
const MAX_WAIT_MS = 2000

/** 属于引用/操作状态变更的顶级文件或目录名。 */
const REFS_ENTRIES: ReadonlySet<string> = new Set([
  'HEAD',
  'refs',
  'packed-refs',
  'FETCH_HEAD',
  'MERGE_HEAD',
  'REBASE_HEAD',
  'CHERRY_PICK_HEAD',
  'REVERT_HEAD',
  'sequencer',
  'ORIG_HEAD',
  'rebase-merge',
  'rebase-apply',
  'config',
])

/** Where a git dir has its refs: a file for each, or the tables of a repository that uses them. */
const REF_FOLDERS: readonly string[] = ['refs', 'reftable']
const POLLED_FILES: readonly string[] = [
  ...[...REFS_ENTRIES].filter((name) => name !== 'refs'),
  'index',
]

const IGNORED_TOP_LEVEL: ReadonlySet<string> = new Set([
  'objects',
  'logs',
  'worktrees',
  'fsmonitor--daemon',
  'fsmonitor--daemon.ipc',
  'gc.pid',
  'gc.log',
])

/** Ignores internal git/fsmonitor/OS noise that must not re-trigger repository refreshes. */
export function shouldIgnore(filename: string | null): boolean {
  if (filename === null || filename === '') return false
  const segments = filename.split(/[\\/]/).filter(Boolean)
  const first = segments[0]
  if (first !== undefined && IGNORED_TOP_LEVEL.has(first)) return true
  const last = segments[segments.length - 1] ?? ''
  return last === '.DS_Store' || last.endsWith('.lock')
}

/** 根据监听目标类型与变更文件名判定失效维度（refs / worktree）。 */
export function classifyGitDirChange(filename: string | null, isRefsDir: boolean): GitDirChange {
  if (isRefsDir) return { refs: true, worktree: false }
  if (filename === null || filename === '') return { refs: true, worktree: true }
  const segments = filename.split(/[\\/]/).filter(Boolean)
  const first = segments[0] ?? ''
  if (first === 'index') return { refs: false, worktree: true }
  if (REFS_ENTRIES.has(first)) {
    // HEAD、MERGE/REBASE 等变更通常同时影响暂存区与工作区视图，保守标记两类失效。
    return {
      refs: true,
      worktree: first !== 'FETCH_HEAD' && first !== 'refs' && first !== 'packed-refs',
    }
  }
  return { refs: false, worktree: true }
}

export async function watchGitDir(options: GitDirWatchOptions): Promise<GitDirWatch> {
  if (options.watch) return watchRefFolders(options)
  return watchNativeGitDir(options)
}

interface DebouncedTrigger {
  trigger(change: GitDirChange): void
  stop(): void
}

function createDebouncedTrigger(options: GitDirWatchOptions): DebouncedTrigger {
  const debounceMs = options.debounceMs ?? DEBOUNCE_MS
  const maxWaitMs = options.maxWaitMs ?? MAX_WAIT_MS
  let closed = false
  let timer: ReturnType<typeof setTimeout> | null = null
  let burstStart = 0
  let pendingRefs = false
  let pendingWorktree = false

  const fire = (): void => {
    timer = null
    const change: GitDirChange = { refs: pendingRefs, worktree: pendingWorktree }
    pendingRefs = false
    pendingWorktree = false
    if (!closed) options.onChange(change)
  }

  return {
    trigger(change: GitDirChange): void {
      if (closed) return
      pendingRefs = pendingRefs || change.refs
      pendingWorktree = pendingWorktree || change.worktree
      options.onDirty?.(change)
      const now = Date.now()
      if (timer === null) burstStart = now
      else clearTimeout(timer)
      timer = setTimeout(fire, Math.max(0, Math.min(debounceMs, burstStart + maxWaitMs - now)))
      timer.unref()
    },
    stop(): void {
      closed = true
      if (timer !== null) clearTimeout(timer)
      timer = null
    },
  }
}

const NATIVE_GIT_FILTER: NativeWatchFilter = {
  ignoreTopLevel: [...IGNORED_TOP_LEVEL],
  ignoreBasenames: ['.DS_Store'],
  ignoreSuffixes: ['.lock'],
}

function nativePrimaryTargets(options: GitDirWatchOptions): NativeWatchTarget[] {
  if (process.platform === 'linux') {
    // Avoid watching `.git/objects/??` (256+ ignored directories) on Linux inotify.
    const targets: NativeWatchTarget[] = [
      { id: 'dir:git', path: options.gitDir, recursive: false, required: true },
      {
        id: 'prefix:rebase-merge',
        path: join(options.gitDir, 'rebase-merge'),
        boundary: options.gitDir,
        recursive: false,
        required: false,
      },
      {
        id: 'prefix:rebase-apply',
        path: join(options.gitDir, 'rebase-apply'),
        boundary: options.gitDir,
        recursive: false,
        required: false,
      },
    ]
    if (options.commonDir === options.gitDir) {
      targets.push({
        id: 'refs:git',
        path: join(options.gitDir, 'refs'),
        boundary: options.gitDir,
        recursive: true,
        required: false,
      })
    } else {
      targets.push(
        {
          id: 'refs:common',
          path: join(options.commonDir, 'refs'),
          boundary: options.commonDir,
          recursive: true,
          required: true,
        },
        { id: 'dir:common', path: options.commonDir, recursive: false, required: true },
      )
    }
    return targets
  }

  const targets: NativeWatchTarget[] = [
    { id: 'dir:git', path: options.gitDir, recursive: true, required: true },
  ]
  if (options.commonDir !== options.gitDir) {
    targets.push(
      {
        id: 'refs:common',
        path: join(options.commonDir, 'refs'),
        boundary: options.commonDir,
        recursive: true,
        required: true,
      },
      { id: 'dir:common', path: options.commonDir, recursive: false, required: true },
    )
  }
  return targets
}

async function nativeFallbackTargets(
  gitDir: string,
  commonDir: string,
): Promise<NativeWatchTarget[]> {
  const targets: NativeWatchTarget[] = []
  let index = 0
  for (const target of await fallbackTargets(gitDir, commonDir)) {
    const isRoot = target.path === gitDir || target.path === commonDir
    targets.push({
      id: `${target.isRefsDir ? 'refs' : 'dir'}:${index++}`,
      path: target.path,
      boundary: isRoot ? undefined : commonDir,
      recursive: false,
      required: isRoot || target.optional !== true,
      watchMissing: !isRoot && target.optional === true,
    })
  }
  return targets
}

function classifyNativeEntry(targetId: string, relPath: string): GitDirChange | null {
  if (targetId.startsWith('prefix:')) {
    const prefix = targetId.slice('prefix:'.length)
    const name = relPath === '' ? prefix : `${prefix}/${relPath}`
    if (shouldIgnore(name)) return null
    return classifyGitDirChange(name, false)
  }
  const isRefsDir = targetId.startsWith('refs:')
  const name = relPath === '' ? null : relPath
  if (shouldIgnore(name)) return null
  return classifyGitDirChange(name, isRefsDir)
}

const DYNAMIC_SUBDIRS: ReadonlySet<string> = new Set(['refs', 'rebase-merge', 'rebase-apply'])

async function watchNativeGitDir(options: GitDirWatchOptions): Promise<GitDirWatch> {
  const kernel = resolveNativeWatchKernel(options.nativeWatch)
  const debounced = createDebouncedTrigger(options)
  const dirs = [...new Set([options.gitDir, options.commonDir])]
  let mode: GitDirWatch['mode'] = 'recursive'
  let closed = false
  let alive = true
  let refreshingFallback = false
  let refreshFallbackQueued = false

  const needsTargetRefresh = (event: NativeWatchEvent): boolean => {
    const shallow = mode === 'fallback' || process.platform === 'linux'
    if (!shallow && dirs.length === 1) return false
    if (event.rescan || event.truncated) return true
    return event.entries.some(({ targetId, path }) => {
      // notify reports a replaced watch root relative to itself, including
      // refs in a linked worktree and rebase directories watched on Linux.
      if (!path) return true
      if (targetId === 'dir:common' && path === 'refs') return true
      if (mode === 'fallback' && targetId.startsWith('refs:')) return true
      return shallow && targetId.startsWith('dir:') && DYNAMIC_SUBDIRS.has(path)
    })
  }

  const refreshTargets = (activeSession: NativeWatchSession): void => {
    if (closed || !alive) return
    if (mode !== 'fallback') {
      activeSession.updateTargets(nativePrimaryTargets(options))
      return
    }
    if (refreshingFallback) {
      refreshFallbackQueued = true
      return
    }
    refreshingFallback = true
    void (async () => {
      try {
        do {
          refreshFallbackQueued = false
          try {
            const next = await nativeFallbackTargets(options.gitDir, options.commonDir)
            if (closed || !alive) return
            activeSession.updateTargets(next)
          } catch (error) {
            if (!closed && alive) {
              options.onError(error instanceof Error ? error : new Error(String(error)))
            }
          }
        } while (refreshFallbackQueued && !closed && alive)
      } finally {
        refreshingFallback = false
      }
    })()
  }

  const openSession = async (targets: NativeWatchTarget[]): Promise<NativeWatchSession> => {
    const next = new NativeWatchSession({
      kernel,
      watch: {
        targets,
        coalesceMs: NATIVE_GIT_COALESCE_MS,
        filter: NATIVE_GIT_FILTER,
      },
      onTargetsUpdated: () => {
        if (!closed && alive) debounced.trigger({ refs: true, worktree: false })
      },
      onEvent: (event) => {
        if (closed || !alive) return
        if (event.kind === 'error') {
          const error = new Error(event.message || 'Native git directory watch failed')
          if (event.fatal) {
            alive = false
            next.close()
          }
          options.onError(error)
          debounced.trigger({ refs: true, worktree: true })
          return
        }
        if (event.rescan || event.truncated) {
          options.onError(new Error(event.message || 'Git directory watch event queue overflowed'))
          debounced.trigger({ refs: true, worktree: true })
          if (needsTargetRefresh(event)) refreshTargets(next)
          return
        }
        let refs = false
        let worktree = false
        let matched = false
        for (const entry of event.entries) {
          const classified = classifyNativeEntry(entry.targetId, entry.path)
          if (!classified) continue
          refs = refs || classified.refs
          worktree = worktree || classified.worktree
          matched = true
        }
        if (matched) debounced.trigger({ refs, worktree })
        if (needsTargetRefresh(event)) refreshTargets(next)
      },
      onError: (error) => {
        options.onError(error)
      },
    })
    try {
      await next.ready
    } catch (error) {
      next.close()
      throw error
    }
    return next
  }

  let session: NativeWatchSession
  try {
    session = await openSession(nativePrimaryTargets(options))
  } catch (primaryError) {
    options.onError(primaryError instanceof Error ? primaryError : new Error(String(primaryError)))
    mode = 'fallback'
    try {
      session = await openSession(await nativeFallbackTargets(options.gitDir, options.commonDir))
    } catch (fallbackError) {
      closed = true
      alive = false
      debounced.stop()
      if (options.nativeWatch) throw fallbackError
      options.onError(
        fallbackError instanceof Error ? fallbackError : new Error(String(fallbackError)),
      )
      return watchRefFolders(options)
    }
  }

  return {
    mode,
    get open() {
      return !closed && alive
    },
    async retry() {},
    get alive() {
      return !closed && alive
    },
    close() {
      if (closed) return
      closed = true
      alive = false
      debounced.stop()
      session.close()
    },
  }
}

interface FallbackTarget {
  path: string
  isRefsDir: boolean
  optional?: boolean
}

// Watches the git dir plus the shared branch and remote ref subdirectories, one level at a time.
async function fallbackTargets(gitDir: string, commonDir: string): Promise<FallbackTarget[]> {
  const targets: FallbackTarget[] = []
  if (gitDir !== commonDir) {
    targets.push({ path: gitDir, isRefsDir: false })
  }
  const remotesDir = join(commonDir, 'refs', 'remotes')
  targets.push(
    { path: commonDir, isRefsDir: false },
    { path: join(commonDir, 'refs', 'heads'), isRefsDir: true },
    { path: remotesDir, isRefsDir: true, optional: true },
  )
  try {
    const remotes = await readdir(remotesDir, { withFileTypes: true })
    for (const entry of remotes) {
      if (entry.isDirectory()) {
        targets.push({ path: join(remotesDir, entry.name), isRefsDir: true })
      }
    }
  } catch {
    // Directory may not exist yet before any remote has been fetched.
  }
  return targets
}

async function watchRefFolders(options: GitDirWatchOptions): Promise<GitDirWatch> {
  const watch = options.watch ?? watchUntilGone
  const debounceMs = options.debounceMs ?? DEBOUNCE_MS
  const maxWaitMs = options.maxWaitMs ?? MAX_WAIT_MS
  const watchers: FSWatcher[] = []
  const { gitDir, commonDir } = options
  const dirs = [...new Set([gitDir, commonDir])]
  // A linked worktree has refs of its own, such as the ones of a bisect.
  const refRoots = dirs.flatMap((dir) => REF_FOLDERS.map((name) => join(dir, name)))
  let folders: RefFolders | null = null
  let poll: RefPoll | null = null
  let retrying: Promise<void> | null = null
  let closed = false
  let open = true
  /** Counts the attempts to watch, so nothing of an earlier one is heard. */
  let turn = 0
  let timer: ReturnType<typeof setTimeout> | null = null
  let burstStart = 0
  let pendingRefs = false
  let pendingWorktree = false

  const clearTimer = (): void => {
    if (timer !== null) {
      clearTimeout(timer)
      timer = null
    }
    pendingRefs = false
    pendingWorktree = false
  }

  const fire = (): void => {
    timer = null
    const change: GitDirChange = { refs: pendingRefs, worktree: pendingWorktree }
    pendingRefs = false
    pendingWorktree = false
    if (!closed) options.onChange(change)
  }
  const trigger = (change: GitDirChange): void => {
    if (closed) return
    pendingRefs = pendingRefs || change.refs
    pendingWorktree = pendingWorktree || change.worktree
    options.onDirty?.(change)
    const now = Date.now()
    if (timer === null) burstStart = now
    else clearTimeout(timer)
    timer = setTimeout(fire, Math.max(0, Math.min(debounceMs, burstStart + maxWaitMs - now)))
    timer.unref()
  }

  const closeAll = (): void => {
    turn += 1
    folders?.close()
    folders = null
    for (const watcher of watchers.splice(0)) {
      try {
        watcher.close()
      } catch {
        // Ignore close errors while tearing down watchers.
      }
    }
  }

  const startPoll = async (): Promise<void> => {
    const next = new RefPoll({
      roots: refRoots,
      files: dirs.flatMap((dir) => POLLED_FILES.map((name) => join(dir, name))),
      everyMs: options.pollMs,
      onChange: ({ refs, files }) => {
        const change: GitDirChange = { refs, worktree: false }
        for (const file of files) {
          const of = classifyGitDirChange(basename(file), false)
          change.refs ||= of.refs
          change.worktree ||= of.worktree
        }
        trigger(change)
      },
    })
    poll?.close()
    poll = next
    await next.start()
  }

  /** What was watched failed while it was. */
  const lost = (error: Error): void => {
    closeAll()
    if (isGone(error)) open = false
    else {
      const from = performance.now()
      void startPoll().then(() => {
        // The refresh below may have read before the first look.
        if (performance.now() - from >= debounceMs) trigger({ refs: true, worktree: true })
      })
    }
    options.onError(error)
    trigger({ refs: true, worktree: true })
  }

  const add = (path: string, recursive: boolean, isRefsDir: boolean): void => {
    const run = turn
    const watcher = watch(path, { recursive, persistent: false }, (event, filename) => {
      if (closed || run !== turn) return
      const name = filename === null ? null : filename.toString()
      if (folders && event !== 'change') {
        for (const root of REF_FOLDERS) {
          if (!name || name === root) folders.look(join(path, root))
        }
      }
      if (!shouldIgnore(name)) trigger(classifyGitDirChange(name, isRefsDir))
    })
    watchers.push(watcher)
    watcher.on('error', (error) => {
      if (!closed && run === turn) lost(error)
    })
  }

  /** Watches everything; what keeps it from that is returned. */
  const attach = async (): Promise<{ mode: 'recursive' | 'fallback'; error: Error | null }> => {
    try {
      add(gitDir, true, false)
      if (commonDir !== gitDir) {
        add(join(commonDir, 'refs'), true, true)
        add(commonDir, false, false)
      }
      return { mode: 'recursive', error: null }
    } catch {
      // Watch one folder at a time when watching a tree fails.
      closeAll()
    }
    const max = options.maxRefFolders ?? REF_FOLDERS_MAX
    // Known without watching so many of them again.
    if (poll && poll.size > max) return { mode: 'fallback', error: tooMany(max) }
    const run = turn
    try {
      const next = new RefFolders({
        watch,
        roots: refRoots,
        max,
        onChange: () => trigger({ refs: true, worktree: false }),
        onError: (error) => {
          if (!closed && run === turn) lost(error)
        },
      })
      folders = next
      for (const dir of dirs) add(dir, false, false)
      await next.open()
    } catch (error) {
      if (run === turn) closeAll()
      return { mode: 'fallback', error: error instanceof Error ? error : new Error(String(error)) }
    }
    if (closed) closeAll()
    return { mode: 'fallback', error: null }
  }

  const first = await attach()
  const { error } = first
  let mode: GitDirWatch['mode'] = first.mode
  if (error) {
    clearTimer()
    if (isGone(error)) open = false
    // Watching can have failed by itself meanwhile, which polls already.
    else if (!poll) await startPoll()
    options.onError(error)
  }

  const retry = async (): Promise<void> => {
    const before = poll
    if (!before || closed) return
    const attached = await attach()
    if (closed || attached.error || poll !== before) return
    // What changed since the last look and before the watches were there.
    await before.now()
    if (poll !== before) return
    before.close()
    poll = null
    mode = attached.mode
  }

  return {
    get mode() {
      return poll ? 'polling' : mode
    },
    get alive() {
      return !closed && open && poll === null
    },
    get open() {
      return !closed && open
    },
    retry() {
      retrying ??= retry().finally(() => (retrying = null))
      return retrying
    },
    close() {
      closed = true
      clearTimer()
      closeAll()
      poll?.close()
    },
  }
}

export type StartGitDirWatch = (options: GitDirWatchOptions) => Promise<GitDirWatch>

/**
 * 在同一仓库的多个持有者之间共享同一个 git 目录 watcher；若底层 watcher 失效，
 * 下次 acquire 会创建新实例，旧持有者按自身感知自行释放。
 */
export function createGitDirWatchPool(
  start: StartGitDirWatch = watchGitDir,
  keyOf: (path: string) => string = (path) => path,
): { acquire(options: GitDirWatchOptions): Promise<GitDirWatch>; size(): number } {
  interface Owner {
    onDirty?(change: GitDirChange): void
    onChange(change?: GitDirChange): void
    onError(error: Error): void
  }
  interface Shared {
    watch: GitDirWatch | null
    starting: Promise<GitDirWatch>
    owners: Set<Owner>
  }
  const shared = new Map<string, Shared>()

  return {
    async acquire(options) {
      const key = `${keyOf(options.gitDir)}\0${keyOf(options.commonDir)}`
      let entry = shared.get(key)
      if (entry?.watch && !entry.watch.open) entry = undefined
      const owner: Owner = {
        onDirty: options.onDirty,
        onChange: options.onChange,
        onError: options.onError,
      }
      const joined = entry !== undefined
      if (!entry) {
        const created: Shared = {
          watch: null,
          starting: Promise.resolve(null as unknown as GitDirWatch),
          owners: new Set([owner]),
        }
        created.starting = start({
          ...options,
          onDirty: (change) => {
            for (const item of [...created.owners]) item.onDirty?.(change)
          },
          onChange: (change) => {
            for (const item of [...created.owners]) item.onChange(change)
          },
          onError: (error) => {
            if (created.watch && !created.watch.open && shared.get(key) === created) {
              shared.delete(key)
            }
            for (const item of [...created.owners]) item.onError(error)
          },
        }).then(
          (watch) => {
            created.watch = watch
            if (!watch.open && shared.get(key) === created) shared.delete(key)
            if (created.owners.size === 0) {
              watch.close()
              if (shared.get(key) === created) shared.delete(key)
            }
            return watch
          },
          (error: unknown) => {
            if (shared.get(key) === created) shared.delete(key)
            throw error
          },
        )
        shared.set(key, created)
        entry = created
      } else {
        entry.owners.add(owner)
      }
      const current = entry
      let watch: GitDirWatch
      try {
        watch = await current.starting
      } catch (error) {
        current.owners.delete(owner)
        throw error
      }
      if (joined && watch.open && !watch.alive) await watch.retry()
      let closed = false
      return {
        get mode() {
          return watch.mode
        },
        get alive() {
          return !closed && watch.alive
        },
        get open() {
          return !closed && watch.open
        },
        retry: () => watch.retry(),
        close() {
          if (closed) return
          closed = true
          current.owners.delete(owner)
          if (current.owners.size > 0) return
          watch.close()
          if (shared.get(key) === current) shared.delete(key)
        },
      }
    },
    size: () => shared.size,
  }
}
