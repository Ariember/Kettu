// Watches a project's folder while a window or device shows its files, and tells it when what the
// Files pane lists or shows may have changed on disk: inside git or outside it, after an agent's
// edit or another program's.

import path from 'node:path'
import type { FileList } from '@shared/files'
import type { Platform } from '@shared/platform'
import {
  NativeWatchSession,
  resolveNativeWatchKernel,
  type NativeWatchEvent,
  type NativeWatchFilter,
  type NativeWatchKernel,
  type NativeWatchTarget,
} from './native-watch'
import { pathKey } from './paths'
import { WatchedFolderGoneError, whenBack } from './watch-until-gone'

export interface FilesWatchesOptions {
  platform: Platform
  /**
   * Tells a port that the project it named `projectPath` changed on disk; `names` are the entries
   * that did, by their paths from the project's root, or null when not all of them are known.
   */
  changed(portId: string, projectPath: string, names: readonly string[] | null): void
  log(level: 'warn', message: string): void
  /** One recursive watcher for the whole folder, else one per listed folder; by platform. */
  recursive?: boolean
  /** Quiet time before a change is reported. */
  debounceMs?: number
  /** A project's changes are reported at most once in this long, however steadily they come. */
  intervalMs?: number
  /** Folders watched one by one, where each needs a watcher of its own. */
  folderLimit?: number
  /** Emit a reconciliation change once the async native watcher opens; defaults to true. */
  reconcileOnOpen?: boolean
  /** Optional native watch kernel override for tests; defaults to hostKernel(). */
  nativeWatch?: NativeWatchKernel
}

const DEBOUNCE_MS = 150
const INTERVAL_MS = 1000
// Shallow first, well inside Linux's default inotify watch limit.
const FOLDER_LIMIT = 2000
// A change of more entries than this, as a checkout of another branch makes, names none.
const CHANGED_NAMES = 1000
const NATIVE_COALESCE_MS = 25

interface Watched {
  root: string
  /** The path each port named the project by. */
  ports: Map<string, string>
  watch: FolderWatch
}

/** The projects ports watch, each with one watch of its folder shared by every port. */
export class FilesWatches {
  private readonly projects = new Map<string, Watched>()

  constructor(private readonly options: FilesWatchesOptions) {}

  /** Starts telling the port about `root`, a canonical project path, which it named `named`. */
  add(root: string, portId: string, named: string): void {
    const key = pathKey(root, this.options.platform)
    let project = this.projects.get(key)
    if (!project) {
      project = { root, ports: new Map(), watch: this.start(key, root) }
      this.projects.set(key, project)
    } else if (!project.watch.alive) {
      project.watch.close()
      project.watch = this.start(key, root, project.watch)
    }
    project.ports.set(portId, named)
  }

  remove(root: string, portId: string): void {
    const key = pathKey(root, this.options.platform)
    const project = this.projects.get(key)
    if (!project?.ports.delete(portId) || project.ports.size > 0) return
    project.watch.close()
    this.projects.delete(key)
  }

  dropPort(portId: string): void {
    for (const project of [...this.projects.values()]) this.remove(project.root, portId)
  }

  /** What `files.list` gave for `root`, which tells the folders the tree shows. */
  listed(root: string, list: FileList, digest?: string): void {
    this.projects.get(pathKey(root, this.options.platform))?.watch.listed(list, digest)
  }

  /** A folder read on its own, as an ignored one opened in the tree or one a file was read from. */
  read(root: string, folder: string): void {
    this.projects.get(pathKey(root, this.options.platform))?.watch.read(folder)
  }

  /** A file read for its tab, whose folder then counts wherever it is in the tree. */
  opened(root: string, file: string): void {
    this.read(root, file.split(/[\\/]/).filter(Boolean).slice(0, -1).join('/'))
  }

  /** Immediately notifies ports watching `root` after the host itself modified files on disk. */
  notify(root: string): void {
    const project = this.projects.get(pathKey(root, this.options.platform))
    if (!project) return
    for (const [portId, named] of project.ports) this.options.changed(portId, named, null)
  }

  /** Waits until the native watcher for `root` has finished opening (or settled on failure). */
  async ready(root: string): Promise<void> {
    const project = this.projects.get(pathKey(root, this.options.platform))
    if (project) await project.watch.ready
  }

  stop(): void {
    for (const project of this.projects.values()) project.watch.close()
    this.projects.clear()
  }

  private start(key: string, root: string, before?: FolderWatch): FolderWatch {
    const { platform } = this.options
    const watch = new FolderWatch({
      root,
      platform,
      recursive: this.options.recursive ?? (platform === 'darwin' || platform === 'win32'),
      debounceMs: this.options.debounceMs ?? DEBOUNCE_MS,
      intervalMs: this.options.intervalMs ?? INTERVAL_MS,
      folderLimit: this.options.folderLimit ?? FOLDER_LIMIT,
      reconcileOnOpen: this.options.reconcileOnOpen ?? true,
      native: resolveNativeWatchKernel(this.options.nativeWatch),
      onChange: (names) => {
        const project = this.projects.get(key)
        if (!project) return
        for (const [portId, named] of project.ports) this.options.changed(portId, named, names)
      },
      onError: (error) =>
        this.options.log('warn', `Watching the files of ${root} failed: ${error.message}`),
      onBack: () => {
        const project = this.projects.get(key)
        if (project?.watch !== watch) return
        watch.close()
        project.watch = this.start(key, root, watch)
        if (this.options.reconcileOnOpen === false) this.notify(root)
      },
    })
    if (before) watch.takeFrom(before)
    return watch
  }
}

interface FolderWatchOptions {
  root: string
  platform: Platform
  recursive: boolean
  debounceMs: number
  intervalMs: number
  folderLimit: number
  reconcileOnOpen: boolean
  native: NativeWatchKernel
  onChange(names: readonly string[] | null): void
  onError(error: Error): void
  onBack(): void
}

/** One project folder's watchers and the rules for which of their changes count. */
class FolderWatch {
  private nativeSession: NativeWatchSession | null = null
  private lastNativeFolders: string[] | null = null
  private readsNodeModules = false
  private recursive: boolean
  private closed = false
  private dead = false
  private timer: ReturnType<typeof setTimeout> | null = null
  private burstStart = 0
  private lastFired = 0
  /** Folders the last list leaves unread, as a whole: ignored ones. */
  private ignored = new Set<string>()
  /** Folders the last list names or holds files in; null until a list arrives. */
  private listedFolders: Set<string> | null = null
  private listedDigest: string | undefined
  /** Folders read on their own, whose direct entries count wherever they are. */
  private readonly readFolders = new Set<string>()
  /** What changed since the last report; null once an entry is not known or there are too many. */
  private names: Set<string> | null = new Set()
  private readonly startup: Promise<void>

  constructor(private readonly options: FolderWatchOptions) {
    this.recursive = options.recursive
    this.startup = this.startNative(options.native)
  }

  get alive(): boolean {
    return !this.dead && !this.closed
  }

  get ready(): Promise<void> {
    return this.startup
  }

  /** Takes over what a watch that failed knew of the folder. */
  takeFrom(before: FolderWatch): void {
    this.ignored = before.ignored
    this.listedFolders = before.listedFolders
    for (const folder of before.readFolders) this.readFolders.add(folder)
    if (before.readsNodeModules) this.includeNodeModules()
    if (!this.recursive) this.reconcile()
  }

  listed(list: FileList, digest?: string): void {
    // Only a digest from this watch's previous full listing can stand in for its folders.
    if (digest !== undefined && digest === this.listedDigest) return
    this.ignored = new Set(list.ignoredFolders ?? [])
    const folders = new Set<string>()
    const addParents = (entry: string): void => {
      for (
        let slash = entry.lastIndexOf('/');
        slash > 0;
        slash = entry.lastIndexOf('/', slash - 1)
      ) {
        const folder = entry.slice(0, slash)
        if (folders.has(folder)) return
        folders.add(folder)
      }
    }
    for (const file of list.paths) addParents(file)
    for (const file of list.ignored ?? []) addParents(file)
    for (const folder of list.ignoredFolders ?? []) addParents(folder)
    for (const folder of list.partialFolders ?? []) addParents(folder)
    for (const folder of list.folders) {
      folders.add(folder)
      addParents(folder)
    }
    this.listedFolders = folders
    this.listedDigest = digest
    if (!this.recursive) this.reconcile()
  }

  read(folder: string): void {
    const parts = folder.split(/[\\/]/).filter(Boolean)
    const normal = parts.join('/')
    if (this.readFolders.has(normal)) return
    const alreadyShown =
      !this.recursive && (normal === '' || (this.listedFolders?.has(normal) && this.shows(parts)))
    this.readFolders.add(normal)
    if (parts.includes('node_modules')) this.includeNodeModules()
    if (!this.recursive && !alreadyShown) this.reconcile()
  }

  close(): void {
    this.closed = true
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    this.nativeSession?.close()
    this.nativeSession = null
  }

  private nativeFilter(): NativeWatchFilter {
    return {
      ignoreDirSegments: this.readsNodeModules ? ['.git'] : ['.git', 'node_modules'],
    }
  }

  private includeNodeModules(): void {
    if (this.readsNodeModules) return
    this.readsNodeModules = true
    if (!this.nativeSession || this.closed || this.dead) return
    this.nativeSession.updateFilter(this.nativeFilter())
  }

  private nativeTargets(folders: string[]): NativeWatchTarget[] {
    if (this.recursive) {
      return [{ id: '', path: this.options.root, recursive: true, required: true }]
    }
    return folders.map((folder) => ({
      id: folder,
      path: folder === '' ? this.options.root : path.join(this.options.root, folder),
      boundary: folder === '' ? undefined : this.options.root,
      recursive: false,
      required: folder === '',
    }))
  }

  private async startNative(kernel: NativeWatchKernel): Promise<void> {
    const initialFolders = this.recursive ? [] : this.wanted()
    this.lastNativeFolders = this.recursive ? null : initialFolders
    const session = new NativeWatchSession({
      kernel,
      watch: {
        targets: this.nativeTargets(initialFolders),
        coalesceMs: NATIVE_COALESCE_MS,
        filter: this.nativeFilter(),
      },
      onEvent: (event) => this.handleNativeEvent(event),
      onRootChange: (exists) => {
        if (exists) {
          // A replacement can already occupy the same path. Let the kernel check its identity.
          session.updateTargets(this.nativeTargets(this.recursive ? [] : this.wanted()))
          return
        }
        this.fail(new WatchedFolderGoneError(this.options.root))
        whenBack(this.options.root, () => !this.closed, this.options.onBack)
      },
      onError: (error) => {
        if (this.closed || this.dead) this.options.onError(error)
        else this.fail(error)
      },
    })
    this.nativeSession = session
    try {
      await session.ready
      // Reconcile once after async open so disk edits made while starting are not missed.
      if (
        this.options.reconcileOnOpen &&
        !this.closed &&
        !this.dead &&
        this.nativeSession === session
      ) {
        this.trigger()
      }
    } catch (error) {
      if (this.closed || this.dead || this.nativeSession !== session) return
      if (this.recursive) {
        // Report the recursive failure explicitly and degrade once to per-folder native targets.
        this.options.onError(error instanceof Error ? error : new Error(String(error)))
        session.close()
        this.nativeSession = null
        this.recursive = false
        await this.startNative(kernel)
        return
      }
      this.fail(error)
    }
  }

  private handleNativeEvent(event: NativeWatchEvent): void {
    if (this.closed || this.dead) return
    if (event.kind === 'error') {
      const error = new Error(event.message || 'Native filesystem watch failed')
      if (event.fatal || event.targetId === '') {
        this.fail(error)
      } else {
        this.options.onError(error)
        this.trigger()
      }
      return
    }
    if (event.rescan) {
      this.options.onError(new Error(event.message || 'Filesystem watch event queue overflowed'))
      this.trigger()
      return
    }
    for (const entry of event.entries) {
      if (entry.path === '') {
        this.trigger()
        return
      }
      const relative = entry.targetId === '' ? entry.path : `${entry.targetId}/${entry.path}`
      if (this.counts(relative)) {
        this.trigger(relative)
      }
    }
    if (event.truncated) this.trigger()
  }

  /** Whether a change to the entry at `relative` can change what the tree lists or shows. */
  private counts(relative: string): boolean {
    const segments = relative.split(/[\\/]/).filter((s) => s !== '' && s !== '.')
    return segments.length === 0 || this.shows(segments.slice(0, -1))
  }

  /** Whether the tree shows what is directly in the folder of these segments. */
  private shows(folder: string[]): boolean {
    if (folder.includes('.git')) return false
    if (this.readFolders.has(folder.join('/'))) return true
    if (folder.includes('node_modules')) return false
    let prefix = ''
    for (const segment of folder) {
      prefix = prefix === '' ? segment : `${prefix}/${segment}`
      if (this.ignored.has(prefix)) return false
    }
    return true
  }

  /** In a watcher per folder: the folders the tree shows, shallow first, as many as allowed. */
  private wanted(): string[] {
    const candidates = new Set<string>([''])
    for (const folder of this.listedFolders ?? []) candidates.add(folder)
    for (const folder of this.readFolders) candidates.add(folder)
    const levels: string[][] = []
    for (const folder of candidates) {
      const parts = folder === '' ? [] : folder.split('/')
      if (!this.shows(parts)) continue
      const level = (levels[parts.length] ??= [])
      level.push(folder)
    }
    const shown: string[] = []
    for (const level of levels) {
      if (!level) continue
      const room = this.options.folderLimit - shown.length
      if (room <= 0) break
      shown.push(...level.sort().slice(0, room))
    }
    return shown
  }

  private reconcile(): void {
    if (this.closed || this.dead || !this.nativeSession) return
    const folders = this.wanted()
    if (
      this.lastNativeFolders !== null &&
      this.lastNativeFolders.length === folders.length &&
      this.lastNativeFolders.every((folder, index) => folder === folders[index])
    ) {
      return
    }
    this.lastNativeFolders = folders
    this.nativeSession.updateTargets(this.nativeTargets(folders))
  }

  private fail(error: unknown): void {
    if (this.dead || this.closed) return
    this.dead = true
    this.nativeSession?.close()
    this.nativeSession = null
    this.options.onError(error instanceof Error ? error : new Error(String(error)))
    // What the folder holds now is read once more, so the pane shows it, or why it cannot.
    this.trigger()
  }

  private trigger(changed?: string): void {
    if (this.closed) return
    if (changed === undefined) this.names = null
    else {
      this.names?.add(this.options.platform === 'win32' ? changed.replaceAll('\\', '/') : changed)
    }
    if (this.names && this.names.size > CHANGED_NAMES) this.names = null
    const now = Date.now()
    if (this.timer === null) this.burstStart = now
    else clearTimeout(this.timer)
    const { debounceMs, intervalMs } = this.options
    const due = Math.max(
      Math.min(now + debounceMs, this.burstStart + intervalMs),
      this.lastFired + intervalMs,
    )
    this.timer = setTimeout(() => this.fire(), Math.max(0, due - now))
    this.timer.unref()
  }

  private fire(): void {
    this.timer = null
    if (this.closed) return
    this.lastFired = Date.now()
    const { names } = this
    this.names = new Set()
    this.options.onChange(names && [...names])
  }
}
