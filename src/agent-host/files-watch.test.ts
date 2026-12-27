import { afterEach, describe, expect, it, vi } from 'vitest'
import { FilesWatches } from './files-watch'
import { answerFileList } from './files/io-helpers'
import { createFakeNativeKernel } from './testing/native-watch'

describe('FilesWatches native integration', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('keeps the latest folder visibility for each watch even when a caller knows the digest', async () => {
    const fake = createFakeNativeKernel()
    const watches = new FilesWatches({
      platform: 'linux',
      nativeWatch: fake.kernel,
      reconcileOnOpen: false,
      changed: () => {},
      log: () => {},
    })
    const root = '/repo'
    const update = async (ignoredFolders: string[]) => {
      const list = { paths: ['a/file', 'b/file'], folders: [], ignoredFolders, truncated: false }
      const known = answerFileList(list, undefined).digest
      const answer = answerFileList(list, known)
      expect(answer.unchanged).toBe(true)
      watches.listed(root, list, answer.digest)
      await Promise.resolve()
    }
    watches.add(root, 'p', root)
    await watches.ready(root)
    await update(['a'])
    await update(['a'])
    watches.read(root, 'b')
    await update(['b'])
    await update(['a'])
    expect(fake.handles[0]?.targetUpdates.map((targets) => targets.map((t) => t.id))).toEqual([
      ['', 'b'],
      ['', 'a', 'b'],
      ['', 'b'],
    ])
    watches.remove(root, 'p')
    watches.add(root, 'p', root)
    await watches.ready(root)
    await update(['a'])
    expect(fake.handles[1]?.targetUpdates[0]?.map((t) => t.id)).toEqual(['', 'b'])
    watches.stop()
  })

  it('uses a single native watcher on Linux and updates targets with root boundaries', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel()
    const changes: Array<[string, string]> = []
    const warnings: string[] = []
    const watches = new FilesWatches({
      platform: 'linux',
      debounceMs: 20,
      intervalMs: 100,
      folderLimit: 4,
      nativeWatch: fake.kernel,
      changed: (portId, projectPath) => changes.push([portId, projectPath]),
      log: (_level, message) => warnings.push(message),
    })

    watches.add('/repo', 'p1', '/repo')
    await vi.waitFor(() => expect(fake.handles).toHaveLength(1))
    expect(fake.handles[0]!.options.targets).toEqual([
      { id: '', path: '/repo', boundary: undefined, recursive: false, required: true },
    ])
    // Settle the initial post-open reconcile notification.
    await vi.advanceTimersByTimeAsync(25)
    expect(changes).toEqual([['p1', '/repo']])
    changes.length = 0

    watches.listed('/repo', {
      paths: ['src/a.ts', 'src/nested/b.ts', 'dist/out.js'],
      folders: ['src', 'src/nested', 'docs'],
      ignoredFolders: ['dist'],
      truncated: false,
    })
    await vi.waitFor(() => expect(fake.handles[0]!.targetUpdates).toHaveLength(1))
    // Still a single OS watcher; non-root folders carry the root boundary and optional flag.
    expect(fake.handles).toHaveLength(1)
    const updated = fake.handles[0]!.targetUpdates[0]!
    expect(updated.map((t) => t.id)).toEqual(['', 'docs', 'src', 'src/nested'])
    expect(updated[0]!.required).toBe(true)
    expect(updated[1]!.boundary).toBe('/repo')
    expect(updated[1]!.required).toBe(false)

    // Identical list does not issue a redundant target update.
    watches.listed('/repo', {
      paths: ['src/a.ts', 'src/nested/b.ts', 'dist/out.js'],
      folders: ['src', 'src/nested', 'docs'],
      ignoredFolders: ['dist'],
      truncated: false,
    })
    await Promise.resolve()
    expect(fake.handles[0]!.targetUpdates).toHaveLength(1)

    // Ignored paths do not fire; visible paths fire after debounce/interval.
    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: '', path: 'dist/out.js' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(120)
    expect(changes).toHaveLength(0)

    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: 'src', path: 'a.ts' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(25)
    expect(changes).toEqual([['p1', '/repo']])
    expect(warnings).toHaveLength(0)

    watches.stop()
    expect(fake.handles[0]!.closed).toBe(true)
  })

  it('surfaces rescan overflows visibly, updates node_modules filter on read, and suppresses callbacks after close', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel()
    const changes: Array<[string, string]> = []
    const warnings: string[] = []
    const watches = new FilesWatches({
      platform: 'darwin',
      debounceMs: 10,
      intervalMs: 50,
      nativeWatch: fake.kernel,
      changed: (portId, projectPath) => changes.push([portId, projectPath]),
      log: (_level, message) => warnings.push(message),
    })

    watches.add('/repo', 'p1', '/repo')
    await vi.waitFor(() => expect(fake.handles).toHaveLength(1))
    await vi.advanceTimersByTimeAsync(60)
    expect(changes).toHaveLength(1)
    expect(fake.handles[0]!.options.filter?.ignoreDirSegments).toEqual(['.git', 'node_modules'])

    // Reading inside a nested node_modules relaxes the native filter while keeping `.git` ignored.
    watches.read('/repo', 'packages/a/node_modules/pkg')
    expect(fake.handles[0]!.filterUpdates).toEqual([{ ignoreDirSegments: ['.git'] }])

    // Kernel queue overflow must log visibly and trigger a refresh.
    fake.handles[0]!.emit({
      kind: 'overflow',
      entries: [],
      truncated: false,
      rescan: true,
      fatal: false,
      message: 'Filesystem watch event queue overflowed',
    })
    await vi.advanceTimersByTimeAsync(60)
    expect(warnings).toHaveLength(1)
    expect(warnings[0]).toContain('overflowed')
    expect(changes).toHaveLength(2)

    // Fatal error marks watch dead and triggers one refresh; re-adding starts a fresh watcher.
    fake.handles[0]!.emit({
      kind: 'error',
      entries: [],
      truncated: false,
      rescan: true,
      fatal: true,
      message: 'System file watch limit reached',
    })
    await vi.advanceTimersByTimeAsync(60)
    expect(fake.handles[0]!.closed).toBe(true)
    expect(warnings).toHaveLength(2)
    expect(changes).toHaveLength(3)

    watches.add('/repo', 'p1', '/repo')
    await vi.waitFor(() => expect(fake.handles).toHaveLength(2))
    // Preserved readFolders from the dead watch.
    expect(fake.handles[1]!.options.filter?.ignoreDirSegments).toEqual(['.git', 'node_modules'])
    expect(fake.handles[1]!.filterUpdates).toEqual([{ ignoreDirSegments: ['.git'] }])
    await vi.advanceTimersByTimeAsync(60)
    expect(changes).toHaveLength(4)

    // Closing suppresses any further callbacks.
    watches.remove('/repo', 'p1')
    expect(fake.handles[1]!.closed).toBe(true)
    fake.handles[1]!.emit({
      kind: 'change',
      entries: [{ targetId: '', path: 'src/index.ts' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(100)
    expect(changes).toHaveLength(4)
  })

  it('closes native handle if stopped before async open resolves', async () => {
    let releaseOpen: (() => void) | null = null
    const fake = createFakeNativeKernel(async () => {
      await new Promise<void>((resolve) => {
        releaseOpen = resolve
      })
    })
    const changes: Array<[string, string]> = []
    const watches = new FilesWatches({
      platform: 'win32',
      debounceMs: 10,
      intervalMs: 50,
      nativeWatch: fake.kernel,
      changed: (portId, projectPath) => changes.push([portId, projectPath]),
      log: () => {},
    })

    watches.add('C:\\repo', 'p1', 'C:\\repo')
    await vi.waitFor(() => expect(releaseOpen).not.toBeNull())
    watches.stop()
    releaseOpen!()
    await vi.waitFor(() => expect(fake.handles).toHaveLength(1))
    await vi.waitFor(() => expect(fake.handles[0]!.closed).toBe(true))
    expect(changes).toHaveLength(0)
  })

  it('degrades visibly from a failed recursive open to per-folder native targets', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel((call) => {
      if (call === 1) throw new Error('recursive watch unsupported')
    })
    const changes: Array<[string, string]> = []
    const warnings: string[] = []
    const watches = new FilesWatches({
      platform: 'darwin',
      debounceMs: 10,
      intervalMs: 50,
      nativeWatch: fake.kernel,
      changed: (portId, projectPath) => changes.push([portId, projectPath]),
      log: (_level, message) => warnings.push(message),
    })

    watches.add('/repo', 'p1', '/repo')
    await vi.waitFor(() => expect(fake.handles).toHaveLength(1))
    expect(warnings).toHaveLength(1)
    expect(warnings[0]).toContain('recursive watch unsupported')
    expect(fake.handles[0]!.options.targets).toEqual([
      { id: '', path: '/repo', boundary: undefined, recursive: false, required: true },
    ])

    await vi.advanceTimersByTimeAsync(15)
    expect(changes).toEqual([['p1', '/repo']])

    watches.listed('/repo', {
      paths: ['src/index.ts'],
      folders: ['src'],
      ignoredFolders: [],
      truncated: false,
    })
    await vi.waitFor(() => expect(fake.handles[0]!.targetUpdates).toHaveLength(1))
    expect(fake.handles[0]!.targetUpdates[0]!.map((t) => t.id)).toEqual(['', 'src'])

    watches.stop()
    expect(fake.handles[0]!.closed).toBe(true)
  })

  it('delivers changed entry names, supports partialFolders, and honors reconcileOnOpen=false with ready()', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel()
    const events: Array<{ portId: string; projectPath: string; names: readonly string[] | null }> =
      []
    const watches = new FilesWatches({
      platform: 'linux',
      debounceMs: 20,
      intervalMs: 50,
      reconcileOnOpen: false,
      nativeWatch: fake.kernel,
      changed: (portId, projectPath, names) => events.push({ portId, projectPath, names }),
      log: () => {},
    })

    watches.add('/repo', 'p1', '/repo')
    await watches.ready('/repo')
    await vi.advanceTimersByTimeAsync(100)
    // reconcileOnOpen=false suppresses the initial post-open reconcile notification.
    expect(events).toEqual([])

    // partialFolders parents are included in per-folder native targets on Linux.
    watches.listed('/repo', {
      paths: ['src/a.ts'],
      folders: [],
      ignoredFolders: [],
      partialFolders: ['packages/app/data'],
      truncated: true,
    })
    await vi.waitFor(() => expect(fake.handles[0]!.targetUpdates).toHaveLength(1))
    expect(fake.handles[0]!.targetUpdates[0]!.map((t) => t.id)).toEqual([
      '',
      'packages',
      'src',
      'packages/app',
    ])

    // Batches all visible entry paths in a single change event instead of stopping at the first.
    fake.handles[0]!.emit({
      kind: 'change',
      entries: [
        { targetId: '', path: 'README.md' },
        { targetId: 'src', path: 'a.ts' },
      ],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(25)
    expect(events).toEqual([
      { portId: 'p1', projectPath: '/repo', names: ['README.md', 'src/a.ts'] },
    ])
    events.length = 0

    // notify(root) and truncated events pass null for names.
    watches.notify('/repo')
    expect(events).toEqual([{ portId: 'p1', projectPath: '/repo', names: null }])
    events.length = 0

    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: '', path: 'a.ts' }],
      truncated: true,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(60)
    expect(events).toEqual([{ portId: 'p1', projectPath: '/repo', names: null }])

    watches.stop()
  })
})
