// 监听仓库的 git 目录，在引用或暂存区发生变化时按防抖窗口通知调用方。

import { watch as fsWatch, type FSWatcher } from 'node:fs'
import { readdir } from 'node:fs/promises'
import { join } from 'node:path'
import {
  resolveNativeWatchKernel,
  type NativeWatchEvent,
  type NativeWatchFilter,
  type NativeWatchHandle,
  type NativeWatchKernel,
  type NativeWatchTarget,
} from '../native-watch'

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
  watch?: WatchFn
  /** Optional native watch kernel override for tests; defaults to hostKernel() when bundled. */
  nativeWatch?: NativeWatchKernel
}

export interface GitDirWatch {
  readonly mode: 'recursive' | 'fallback'
  /** watcher 失败后变为 false，调用方应重新建立监听。 */
  readonly alive: boolean
  close(): void
}

const DEBOUNCE_MS = 300
const MAX_WAIT_MS = 2000
// Flush git events without an extra quiet window so onDirty advances cache epochs immediately.
const NATIVE_GIT_COALESCE_MS = 0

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
  'ORIG_HEAD',
  'rebase-merge',
  'rebase-apply',
  'config',
])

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

async function nativeFallbackTargets(dirs: string[]): Promise<NativeWatchTarget[]> {
  const targets: NativeWatchTarget[] = []
  let index = 0
  for (const dir of dirs) {
    for (const target of await fallbackTargets(dir)) {
      const isRoot = target.path === dir
      targets.push({
        id: `${target.isRefsDir ? 'refs' : 'dir'}:${index++}`,
        path: target.path,
        boundary: isRoot ? undefined : dir,
        recursive: false,
        required: isRoot,
        watchMissing: !isRoot,
      })
    }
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

async function watchGitDirNative(
  options: GitDirWatchOptions,
  kernel: NativeWatchKernel,
): Promise<GitDirWatch> {
  const debounced = createDebouncedTrigger(options)
  const dirs = [...new Set([options.gitDir, options.commonDir])]
  let mode: GitDirWatch['mode'] = 'recursive'
  let handle: NativeWatchHandle
  try {
    handle = await kernel.openWatch({
      targets: nativePrimaryTargets(options),
      coalesceMs: NATIVE_GIT_COALESCE_MS,
      filter: NATIVE_GIT_FILTER,
    })
  } catch (primaryError) {
    options.onError(primaryError instanceof Error ? primaryError : new Error(String(primaryError)))
    mode = 'fallback'
    handle = await kernel.openWatch({
      targets: await nativeFallbackTargets(dirs),
      coalesceMs: NATIVE_GIT_COALESCE_MS,
      filter: NATIVE_GIT_FILTER,
    })
  }

  let closed = false
  let alive = true
  let closing = false
  let refreshingTargets = false
  let refreshTargetsQueued = false

  const closeHandle = (): void => {
    if (closing) return
    closing = true
    void handle.close().catch((error: unknown) => {
      options.onError(error instanceof Error ? error : new Error(String(error)))
    })
  }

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

  const refreshTargets = (): void => {
    if (closed || !alive) return
    if (refreshingTargets) {
      refreshTargetsQueued = true
      return
    }
    refreshingTargets = true
    void (async () => {
      try {
        do {
          refreshTargetsQueued = false
          try {
            const next =
              mode === 'fallback'
                ? await nativeFallbackTargets(dirs)
                : nativePrimaryTargets(options)
            if (closed || !alive) return
            await handle.updateTargets(next)
            if (!closed && alive) debounced.trigger({ refs: true, worktree: false })
          } catch (error) {
            if (!closed && alive)
              options.onError(error instanceof Error ? error : new Error(String(error)))
          }
        } while (refreshTargetsQueued && !closed && alive)
      } finally {
        refreshingTargets = false
      }
    })()
  }

  const onEvent = (event: NativeWatchEvent): void => {
    if (closed || !alive) return
    if (event.kind === 'error') {
      const error = new Error(event.message || 'Native git directory watch failed')
      if (event.fatal) {
        alive = false
        closeHandle()
      }
      options.onError(error)
      debounced.trigger({ refs: true, worktree: true })
      return
    }
    if (event.rescan || event.truncated) {
      options.onError(new Error(event.message || 'Git directory watch event queue overflowed'))
      debounced.trigger({ refs: true, worktree: true })
      if (needsTargetRefresh(event)) refreshTargets()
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
    if (needsTargetRefresh(event)) refreshTargets()
  }

  try {
    handle.listen(onEvent)
  } catch (error) {
    closeHandle()
    throw error
  }

  return {
    mode,
    get alive() {
      return alive
    },
    close() {
      if (closed) return
      closed = true
      debounced.stop()
      closeHandle()
    },
  }
}

export async function watchGitDir(options: GitDirWatchOptions): Promise<GitDirWatch> {
  if (options.watch === undefined) {
    const native = resolveNativeWatchKernel(options.nativeWatch)
    if (native !== undefined) return watchGitDirNative(options, native)
  }

  const watch = options.watch ?? (fsWatch as unknown as WatchFn)
  const debounced = createDebouncedTrigger(options)
  const watchers: FSWatcher[] = []
  let alive = true

  const add = (path: string, recursive: boolean, isRefsDir: boolean): void => {
    const watcher = watch(path, { recursive, persistent: false }, (_event, filename) => {
      const name = filename === null ? null : filename.toString()
      if (!shouldIgnore(name)) debounced.trigger(classifyGitDirChange(name, isRefsDir))
    })
    watcher.on('error', (error) => {
      alive = false
      watcher.close()
      options.onError(error)
      debounced.trigger({ refs: true, worktree: true })
    })
    watchers.push(watcher)
  }

  const closeAll = (): void => {
    for (const watcher of watchers.splice(0)) watcher.close()
  }

  const dirs = [...new Set([options.gitDir, options.commonDir])]
  let mode: GitDirWatch['mode'] = 'recursive'
  try {
    add(options.gitDir, true, false)
    if (options.commonDir !== options.gitDir) {
      add(join(options.commonDir, 'refs'), true, true)
      add(options.commonDir, false, false)
    }
  } catch {
    // Fall back to non-recursive per-directory watchers when recursive mode is unsupported.
    closeAll()
    mode = 'fallback'
    for (const dir of dirs) {
      for (const target of await fallbackTargets(dir)) {
        try {
          add(target.path, false, target.isRefsDir)
        } catch (error) {
          options.onError(error instanceof Error ? error : new Error(String(error)))
        }
      }
    }
  }

  return {
    mode,
    get alive() {
      return alive
    },
    close() {
      debounced.stop()
      closeAll()
    },
  }
}

// 监听 git 目录本身及分支引用所在子目录（每次一层）。
async function fallbackTargets(dir: string): Promise<Array<{ path: string; isRefsDir: boolean }>> {
  const targets: Array<{ path: string; isRefsDir: boolean }> = [
    { path: dir, isRefsDir: false },
    { path: join(dir, 'refs', 'heads'), isRefsDir: true },
    { path: join(dir, 'refs', 'remotes'), isRefsDir: true },
  ]
  try {
    const remotes = await readdir(join(dir, 'refs', 'remotes'), { withFileTypes: true })
    for (const entry of remotes) {
      if (entry.isDirectory()) {
        targets.push({ path: join(dir, 'refs', 'remotes', entry.name), isRefsDir: true })
      }
    }
  } catch {
    // 尚未 fetch 过远端时目录可能不存在。
  }
  return targets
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
      if (entry?.watch && !entry.watch.alive) entry = undefined
      if (!entry) {
        const created: Shared = {
          watch: null,
          starting: Promise.resolve(null as unknown as GitDirWatch),
          owners: new Set(),
        }
        created.starting = start({
          ...options,
          onDirty: (change) => {
            for (const owner of [...created.owners]) owner.onDirty?.(change)
          },
          onChange: (change) => {
            for (const owner of [...created.owners]) owner.onChange(change)
          },
          onError: (error) => {
            for (const owner of [...created.owners]) owner.onError(error)
          },
        }).then(
          (watch) => {
            created.watch = watch
            if (created.owners.size === 0) watch.close()
            return watch
          },
          (error: unknown) => {
            if (shared.get(key) === created) shared.delete(key)
            throw error
          },
        )
        shared.set(key, created)
        entry = created
      }
      const current = entry
      const owner: Owner = {
        onDirty: options.onDirty,
        onChange: options.onChange,
        onError: options.onError,
      }
      current.owners.add(owner)
      let watch: GitDirWatch
      try {
        watch = await current.starting
      } catch (error) {
        current.owners.delete(owner)
        throw error
      }
      let closed = false
      return {
        mode: watch.mode,
        get alive() {
          return !closed && watch.alive
        },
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
