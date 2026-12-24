// Native host-kernel bridge for cross-platform filesystem watching.
// All builds use the bundled Rust watcher via `hostKernel()` and fail loudly
// if the binding is broken.

import { stat } from 'node:fs/promises'
import { resolve } from 'node:path'
import { hostKernel } from './native-kernel'
import { pathKey } from './paths'

export interface NativeWatchTarget {
  id: string
  path: string
  boundary?: string
  recursive: boolean
  required: boolean
  /** For missing nonrecursive settings directories, observe the next component on the nearest existing parent. */
  watchMissing?: boolean
}

export interface NativeWatchFilter {
  entriesOnly?: boolean
  ignoreTopLevel?: string[]
  ignoreDirSegments?: string[]
  ignoreBasenames?: string[]
  ignoreSuffixes?: string[]
}

export interface NativeWatchOptions {
  targets: NativeWatchTarget[]
  coalesceMs?: number
  maxBatchEntries?: number
  filter?: NativeWatchFilter
}

export interface NativeWatchEntry {
  targetId: string
  path: string
}

export interface NativeWatchEvent {
  kind: 'change' | 'overflow' | 'error'
  entries: NativeWatchEntry[]
  truncated: boolean
  rescan: boolean
  fatal: boolean
  message?: string
  targetId?: string
}

export interface NativeWatchHandle {
  listen(listener: (event: NativeWatchEvent) => void): void
  updateTargets(targets: NativeWatchTarget[]): Promise<void>
  updateFilter(filter?: NativeWatchFilter | null): void
  close(): Promise<void>
}

export interface NativeWatchKernel {
  openWatch(options: NativeWatchOptions): Promise<NativeWatchHandle>
}

export function resolveNativeWatchKernel(override?: NativeWatchKernel): NativeWatchKernel {
  const kernel = override ?? hostKernel()
  if (typeof kernel.openWatch !== 'function') {
    throw new Error('The native host kernel does not expose filesystem watching')
  }
  return kernel
}

export interface NativeWatchSessionOptions {
  kernel: NativeWatchKernel
  watch: NativeWatchOptions
  onTargetsUpdated?(): void
  onRootChange?(exists: boolean): void
  onEvent(event: NativeWatchEvent): void
  onError(error: Error): void
}

/**
 * Manages the async open, serialized target updates, filter updates and
 * guaranteed-silent teardown of a single `NativeWatchHandle`.
 */
export class NativeWatchSession {
  private handle: NativeWatchHandle | null = null
  private closed = false
  private pendingTargets: NativeWatchTarget[] | null = null
  private pendingFilter: NativeWatchFilter | null | undefined = undefined
  private updatingTargets = false
  private checkingRoot = false
  private closePromise: Promise<void> | null = null
  readonly ready: Promise<void>

  constructor(private readonly options: NativeWatchSessionOptions) {
    this.ready = this.start()
  }

  private reportError(error: unknown): void {
    this.options.onError(error instanceof Error ? error : new Error(String(error)))
  }

  private async closeHandle(handle: NativeWatchHandle): Promise<void> {
    try {
      await handle.close()
    } catch (error) {
      this.reportError(error)
    }
  }

  private async start(): Promise<void> {
    const handle = await this.options.kernel.openWatch(this.options.watch)
    if (this.closed) {
      await this.closeHandle(handle)
      return
    }
    this.handle = handle
    try {
      if (this.pendingFilter !== undefined) {
        const filter = this.pendingFilter
        this.pendingFilter = undefined
        handle.updateFilter(filter)
      }
      handle.listen((event) => {
        if (this.closed) return
        // A change to the watched directory itself has an empty relative path.
        // It can also be a notification without a filename, so confirm deletion first.
        if (
          this.options.onRootChange &&
          !this.checkingRoot &&
          event.entries.some((item) => item.targetId === '' && !item.path)
        ) {
          const root = this.options.watch.targets.find(
            (target) => target.required && target.id === '',
          )
          if (root) void this.checkRoot(root.path)
        }
        this.options.onEvent(event)
      })
    } catch (error) {
      this.handle = null
      await this.closeHandle(handle)
      throw error
    }
    if (this.pendingTargets !== null) {
      void this.flushTargets()
    }
  }

  private async checkRoot(path: string): Promise<void> {
    this.checkingRoot = true
    let exists: boolean
    try {
      exists = (await stat(path)).isDirectory()
    } catch (error) {
      if (this.closed) return
      const code = (error as NodeJS.ErrnoException).code
      if (code !== 'ENOENT' && code !== 'ENOTDIR') {
        this.reportError(error)
        return
      }
      exists = false
    } finally {
      this.checkingRoot = false
    }
    if (!this.closed) this.options.onRootChange?.(exists)
  }

  updateTargets(targets: NativeWatchTarget[]): void {
    if (this.closed) return
    this.pendingTargets = targets
    if (this.handle && !this.updatingTargets) {
      void this.flushTargets()
    }
  }

  updateFilter(filter?: NativeWatchFilter | null): void {
    if (this.closed) return
    if (!this.handle) {
      this.pendingFilter = filter ?? null
      return
    }
    this.handle.updateFilter(filter ?? null)
  }

  close(): void {
    void this.closeAsync()
  }

  closeAsync(): Promise<void> {
    if (this.closed) return this.closePromise ?? Promise.resolve()
    this.closed = true
    this.pendingTargets = null
    this.pendingFilter = undefined
    const handle = this.handle
    this.handle = null
    this.closePromise = handle ? this.closeHandle(handle) : this.ready.catch(() => {})
    return this.closePromise
  }

  private async flushTargets(): Promise<void> {
    if (this.updatingTargets || this.closed || !this.handle) return
    this.updatingTargets = true
    try {
      while (!this.closed && this.handle && this.pendingTargets !== null) {
        const next = this.pendingTargets
        this.pendingTargets = null
        try {
          await this.handle.updateTargets(next)
          if (!this.closed && this.pendingTargets === null) this.options.onTargetsUpdated?.()
        } catch (error) {
          if (!this.closed) this.reportError(error)
        }
      }
    } finally {
      this.updatingTargets = false
    }
  }
}

export interface DirectoryWatch {
  /** Native handles attach asynchronously. File scans can wait for the first subscription. */
  ready: Promise<void>
  close(): void
}

interface DirectoryObserver {
  changed(name: string | null): void
  failed(error: Error): void
}

const directories = new Map<
  string,
  {
    session: NativeWatchSession
    observers: Set<DirectoryObserver>
  }
>()

// Individual config and transcript files often share a parent directory.
// Keep watching the directory across atomic replacements of those files.
export function watchDirectory(
  folder: string,
  changed: DirectoryObserver['changed'],
  failed: DirectoryObserver['failed'],
  options?: { onReady?: () => void },
): DirectoryWatch {
  const kernel = resolveNativeWatchKernel()
  const key = pathKey(resolve(folder), process.platform)
  let group = directories.get(key)
  if (!group) {
    const observers = new Set<DirectoryObserver>()
    const fail = (error: Error): void => {
      if (directories.get(key)?.session !== session) return
      directories.delete(key)
      session.close()
      for (const observer of observers) observer.failed(error)
      observers.clear()
    }
    const session = new NativeWatchSession({
      kernel,
      watch: { targets: [{ id: '', path: folder, recursive: false, required: true }] },
      onEvent(event) {
        if (event.kind === 'error') {
          fail(new Error(event.message || 'Directory watch failed'))
          return
        }
        // A missing filename or an incomplete batch invalidates every tracked file.
        const names =
          event.rescan || event.truncated ? [null] : event.entries.map((e) => e.path || null)
        for (const name of names) {
          for (const observer of observers) observer.changed(name)
        }
      },
      onError: fail,
    })
    group = { session, observers }
    directories.set(key, group)
    void session.ready.catch(fail)
  }

  const observer = { changed, failed }
  const { session, observers } = group
  observers.add(observer)
  if (options?.onReady) {
    void session.ready.then(
      () => {
        if (observers.has(observer)) options.onReady?.()
      },
      () => {
        /* The group reports startup errors to all observers. */
      },
    )
  }
  return {
    ready: session.ready,
    close() {
      if (!observers.delete(observer) || observers.size || directories.get(key) !== group) return
      directories.delete(key)
      session.close()
    },
  }
}
