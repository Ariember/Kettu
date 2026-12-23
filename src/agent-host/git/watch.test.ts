import { join } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { NativeWatchKernel } from '../native-watch'
import { createFakeNativeKernel } from '../testing/native-watch'
import { createGitDirWatchPool, watchGitDir, type GitDirChange } from './watch'

describe('watchGitDir native integration', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('fires onDirty immediately, classifies rename and linked worktree events, and debounces onChange', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel()
    const dirty: GitDirChange[] = []
    const changes: Array<GitDirChange | undefined> = []
    const errors: Error[] = []

    const watch = await watchGitDir({
      gitDir: '/repo/.git/worktrees/wt1',
      commonDir: '/repo/.git',
      debounceMs: 50,
      maxWaitMs: 200,
      nativeWatch: fake.kernel,
      onDirty: (change) => dirty.push(change),
      onChange: (change) => changes.push(change),
      onError: (error) => errors.push(error),
    })

    expect(watch.mode).toBe('recursive')
    expect(watch.alive).toBe(true)
    expect(fake.handles).toHaveLength(1)
    expect(fake.handles[0]!.options.coalesceMs).toBe(0)

    // Atomic rename batch (index.lock -> index) ignores lock and immediately marks worktree dirty.
    fake.handles[0]!.emit({
      kind: 'change',
      entries: [
        { targetId: 'dir:git', path: 'index.lock' },
        { targetId: 'dir:git', path: 'index' },
      ],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    expect(dirty).toEqual([{ refs: false, worktree: true }])
    expect(changes).toHaveLength(0)

    // Linked worktree ref change merges into the same debounced onChange batch.
    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: 'refs:common', path: 'heads/main' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    expect(dirty).toEqual([
      { refs: false, worktree: true },
      { refs: true, worktree: false },
    ])

    await vi.advanceTimersByTimeAsync(60)
    expect(changes).toEqual([{ refs: true, worktree: true }])
    expect(errors).toHaveLength(0)

    watch.close()
    expect(fake.handles[0]!.closed).toBe(true)

    // No callbacks may fire after close.
    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: 'dir:git', path: 'HEAD' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(100)
    expect(dirty).toHaveLength(2)
    expect(changes).toHaveLength(1)
  })

  it('surfaces overflow/truncation visibly without losing dirty state, and marks fatal errors not alive', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel()
    const dirty: GitDirChange[] = []
    const changes: Array<GitDirChange | undefined> = []
    const errors: Error[] = []

    const watch = await watchGitDir({
      gitDir: '/repo/.git',
      commonDir: '/repo/.git',
      debounceMs: 20,
      nativeWatch: fake.kernel,
      onDirty: (change) => dirty.push(change),
      onChange: (change) => changes.push(change),
      onError: (error) => errors.push(error),
    })

    // Queue overflow must surface via onError and invalidate both refs and worktree while staying alive.
    fake.handles[0]!.emit({
      kind: 'overflow',
      entries: [],
      truncated: false,
      rescan: true,
      fatal: false,
      message: 'Filesystem watch event queue overflowed',
    })
    expect(watch.alive).toBe(true)
    expect(errors).toHaveLength(1)
    expect(dirty).toEqual([{ refs: true, worktree: true }])
    await vi.advanceTimersByTimeAsync(25)
    expect(changes).toEqual([{ refs: true, worktree: true }])

    // Fatal error sets alive = false, closes handle, logs visibly, and ignores subsequent events.
    fake.handles[0]!.emit({
      kind: 'error',
      entries: [],
      truncated: false,
      rescan: true,
      fatal: true,
      message: 'System file watch limit reached',
    })
    expect(watch.alive).toBe(false)
    expect(fake.handles[0]!.closed).toBe(true)
    expect(errors).toHaveLength(2)

    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: 'dir:git', path: 'HEAD' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    expect(dirty).toEqual([
      { refs: true, worktree: true },
      // Linux reattaches shallow targets after overflow and reconciles the refs again.
      ...(process.platform === 'linux' ? [{ refs: true, worktree: false }] : []),
      { refs: true, worktree: true },
    ])
    await vi.advanceTimersByTimeAsync(30)
    expect(changes).toHaveLength(2)

    watch.close()
  })

  it('reattaches a replaced shared refs directory even when its relative path is empty', async () => {
    const fake = createFakeNativeKernel()
    const errors: Error[] = []
    const watch = await watchGitDir({
      gitDir: '/repo/.git/worktrees/topic',
      commonDir: '/repo/.git',
      nativeWatch: fake.kernel,
      onChange: () => {},
      onError: (error) => errors.push(error),
    })
    try {
      const handle = fake.handles[0]!
      handle.emit({
        kind: 'change',
        entries: [{ targetId: 'refs:common', path: '' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await vi.waitFor(() => expect(handle.targetUpdates).toEqual([handle.options.targets]))
      expect(errors).toEqual([])
    } finally {
      watch.close()
    }
  })

  it('falls back to native non-recursive targets when recursive open fails and rethrows if fallback also fails', async () => {
    const fallbackFake = createFakeNativeKernel((call) => {
      if (call === 1) throw new Error('recursive watch unsupported')
    })

    const fallbackErrors: Error[] = []
    const watch = await watchGitDir({
      gitDir: '/repo/.git',
      commonDir: '/repo/.git',
      nativeWatch: fallbackFake.kernel,
      onChange: () => {},
      onError: (error) => fallbackErrors.push(error),
    })
    expect(watch.mode).toBe('fallback')
    expect(watch.alive).toBe(true)
    expect(fallbackErrors).toHaveLength(1)
    expect(fallbackFake.handles).toHaveLength(1)
    expect(fallbackFake.handles[0]!.options.targets.every((t) => !t.recursive)).toBe(true)
    watch.close()

    const failingKernel: NativeWatchKernel = {
      async openWatch() {
        throw new Error('Filesystem watch I/O error (NotFound)')
      },
    }
    await expect(
      watchGitDir({
        gitDir: '/missing/.git',
        commonDir: '/missing/.git',
        nativeWatch: failingKernel,
        onChange: () => {},
        onError: () => {},
      }),
    ).rejects.toThrow('NotFound')
  })

  it('shares a native watcher across pool owners until the last owner closes', async () => {
    vi.useFakeTimers()
    const fake = createFakeNativeKernel()
    const pool = createGitDirWatchPool()
    const seenA: Array<GitDirChange | undefined> = []
    const seenB: Array<GitDirChange | undefined> = []

    const a = await pool.acquire({
      gitDir: '/repo/.git',
      commonDir: '/repo/.git',
      debounceMs: 10,
      nativeWatch: fake.kernel,
      onChange: (change) => seenA.push(change),
      onError: () => {},
    })
    const b = await pool.acquire({
      gitDir: '/repo/.git',
      commonDir: '/repo/.git',
      debounceMs: 10,
      nativeWatch: fake.kernel,
      onChange: (change) => seenB.push(change),
      onError: () => {},
    })

    expect(fake.handles).toHaveLength(1)
    expect(pool.size()).toBe(1)

    fake.handles[0]!.emit({
      kind: 'change',
      entries: [{ targetId: 'dir:git', path: 'HEAD' }],
      truncated: false,
      rescan: false,
      fatal: false,
    })
    await vi.advanceTimersByTimeAsync(15)
    expect(seenA).toEqual([{ refs: true, worktree: true }])
    expect(seenB).toEqual([{ refs: true, worktree: true }])

    a.close()
    expect(fake.handles[0]!.closed).toBe(false)
    expect(pool.size()).toBe(1)
    b.close()
    expect(fake.handles[0]!.closed).toBe(true)
    expect(pool.size()).toBe(0)
  })

  it('uses commonDir for linked-worktree fallback targets and keeps refs/remotes optional', async () => {
    const commonDir = '/mock/wt-repo/.git'
    const gitDir = join(commonDir, 'worktrees', 'wt1')
    const fallbackFake = createFakeNativeKernel((call) => {
      if (call === 1) throw new Error('recursive watch unsupported')
    })

    const watch = await watchGitDir({
      gitDir,
      commonDir,
      nativeWatch: fallbackFake.kernel,
      onChange: () => {},
      onError: () => {},
    })

    expect(watch.mode).toBe('fallback')
    expect(watch.alive).toBe(true)
    const targets = fallbackFake.handles[0]!.options.targets
    expect(
      targets.map((t) => ({ path: t.path, required: t.required, watchMissing: t.watchMissing })),
    ).toEqual([
      { path: gitDir, required: true, watchMissing: false },
      { path: commonDir, required: true, watchMissing: false },
      { path: join(commonDir, 'refs', 'heads'), required: true, watchMissing: false },
      { path: join(commonDir, 'refs', 'remotes'), required: false, watchMissing: true },
    ])

    watch.close()
    expect(watch.alive).toBe(false)
  })

  it('evicts dead watchers from the pool on fatal error and recovers on next acquire', async () => {
    const fake = createFakeNativeKernel()
    const pool = createGitDirWatchPool()
    const errors: Error[] = []

    const first = await pool.acquire({
      gitDir: '/repo/.git',
      commonDir: '/repo/.git',
      nativeWatch: fake.kernel,
      onChange: () => {},
      onError: (error) => errors.push(error),
    })
    expect(pool.size()).toBe(1)

    fake.handles[0]!.emit({
      kind: 'error',
      entries: [],
      truncated: false,
      rescan: true,
      fatal: true,
      message: 'ENOSPC: watch limit reached',
    })
    expect(first.alive).toBe(false)
    expect(errors).toHaveLength(1)
    expect(pool.size()).toBe(0)

    const second = await pool.acquire({
      gitDir: '/repo/.git',
      commonDir: '/repo/.git',
      nativeWatch: fake.kernel,
      onChange: () => {},
      onError: (error) => errors.push(error),
    })
    expect(second.alive).toBe(true)
    expect(fake.handles).toHaveLength(2)
    expect(pool.size()).toBe(1)

    first.close()
    expect(second.alive).toBe(true)
    expect(pool.size()).toBe(1)

    second.close()
    expect(second.alive).toBe(false)
    expect(pool.size()).toBe(0)
  })
})
