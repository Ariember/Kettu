import { writeFileSync } from 'node:fs'
import { mkdir, mkdtemp, realpath, rm, unlink, utimes, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Platform } from '@shared/platform'
import type { NativeWatchKernel } from './native-watch'
import { createFakeNativeKernel } from './testing/native-watch'
import { settingsTargets, watchSettings } from './prepared'

const tempDirs: string[] = []

async function makeTempDir(prefix: string): Promise<string> {
  const dir = await realpath(await mkdtemp(path.join(os.tmpdir(), prefix)))
  tempDirs.push(dir)
  return dir
}

function testPlatform(): Platform {
  if (process.platform === 'win32') return 'win32'
  if (process.platform === 'darwin') return 'darwin'
  return 'linux'
}

function wait(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

/**
 * Writes settings in one go. An asynchronous write empties the file first, and a watcher that
 * looks in between rightly counts the empty file as a change of its own.
 */
function writeSettings(file: string, content: string): void {
  writeFileSync(file, content)
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!
    await rm(dir, { recursive: true, force: true })
  }
})

describe('watchSettings', () => {
  it('ignores .pi/settings.json.lock churn while firing on real .pi/settings.json changes', async () => {
    const root = await makeTempDir('kettu-prepared-pi-')
    const home = path.join(root, 'home')
    const project = path.join(root, 'project')
    const piDir = path.join(project, '.pi')
    const settingsFile = path.join(piDir, 'settings.json')
    const lockFile = path.join(piDir, 'settings.json.lock')
    await mkdir(path.join(home, '.pi', 'agent'), { recursive: true })
    await mkdir(piDir, { recursive: true })
    writeSettings(settingsFile, '{"model":"a"}\n')

    const targets = settingsTargets('pi', project, () => undefined, home, testPlatform())
    let changes = 0
    const unwatch = watchSettings(
      targets,
      () => {
        changes += 1
      },
      30,
      () => {},
    )

    try {
      // Simulate Pi creating and removing a lock file while reading project settings.
      await writeFile(lockFile, '12345')
      await unlink(lockFile)
      await writeFile(lockFile, '67890')
      await unlink(lockFile)
      await wait(200)
      expect(changes).toBe(0)

      // Rewriting identical settings content should also not trigger a rebuild.
      writeSettings(settingsFile, '{"model":"a"}\n')
      await wait(200)
      expect(changes).toBe(0)

      // A real settings modification must trigger.
      writeSettings(settingsFile, '{"model":"b"}\n')
      await vi.waitFor(() => expect(changes).toBe(1), { timeout: 10_000 })

      // Further lock file churn after the real change still must not trigger.
      await writeFile(lockFile, '99999')
      await unlink(lockFile)
      await wait(200)
      expect(changes).toBe(1)

      // Removing the settings file must trigger.
      await unlink(settingsFile)
      await vi.waitFor(() => expect(changes).toBe(2), { timeout: 10_000 })
    } finally {
      unwatch()
    }
  })

  it('re-attaches the inner .pi watcher when .pi is created later without firing on empty dir or lockfiles', async () => {
    const root = await makeTempDir('kettu-prepared-pi-late-')
    const home = path.join(root, 'home')
    const project = path.join(root, 'project')
    const piDir = path.join(project, '.pi')
    const settingsFile = path.join(piDir, 'settings.json')
    const lockFile = path.join(piDir, 'settings.json.lock')
    await mkdir(path.join(home, '.pi', 'agent'), { recursive: true })
    await mkdir(project, { recursive: true })

    const targets = settingsTargets('pi', project, () => undefined, home, testPlatform())
    let changes = 0
    const unwatch = watchSettings(
      targets,
      () => {
        changes += 1
      },
      30,
      () => {},
    )

    try {
      // Creating .pi alone (or with only a lockfile) leaves settings.json absent -> no rebuild.
      await mkdir(piDir, { recursive: true })
      await writeFile(lockFile, 'pid')
      await unlink(lockFile)
      await wait(250)
      expect(changes).toBe(0)

      // Creating settings.json inside the newly watched .pi directory must now trigger.
      writeSettings(settingsFile, '{"provider":"openai"}\n')
      await vi.waitFor(() => expect(changes).toBe(1), { timeout: 10_000 })
    } finally {
      unwatch()
    }
  })

  it('fires when .pi and .pi/settings.json are created together', async () => {
    const root = await makeTempDir('kettu-prepared-pi-together-')
    const home = path.join(root, 'home')
    const project = path.join(root, 'project')
    const piDir = path.join(project, '.pi')
    await mkdir(path.join(home, '.pi', 'agent'), { recursive: true })
    await mkdir(project, { recursive: true })

    const targets = settingsTargets('pi', project, () => undefined, home, testPlatform())
    let changes = 0
    const unwatch = watchSettings(
      targets,
      () => {
        changes += 1
      },
      30,
      () => {},
    )

    try {
      await mkdir(piDir, { recursive: true })
      writeSettings(path.join(piDir, 'settings.json'), '{"enabled":true}\n')
      await vi.waitFor(() => expect(changes).toBe(1), { timeout: 10_000 })
    } finally {
      unwatch()
    }
  })

  it('ignores unrelated sibling files inside .claude, .codex, and .opencode while detecting real config edits', async () => {
    const cases = [
      {
        agentId: 'claude-code' as const,
        subDir: '.claude',
        noiseFile: 'session.lock',
        configFile: 'settings.json',
        content: '{"permissions":{}}\n',
      },
      {
        agentId: 'codex' as const,
        subDir: '.codex',
        noiseFile: 'state.lock',
        configFile: 'config.toml',
        content: 'model = "gpt-5"\n',
      },
      {
        agentId: 'opencode' as const,
        subDir: '.opencode',
        noiseFile: 'cache.lock',
        configFile: 'opencode.json',
        content: '{"model":"test"}\n',
      },
    ]

    for (const tc of cases) {
      const root = await makeTempDir(`kettu-prepared-${tc.agentId}-`)
      const home = path.join(root, 'home')
      const project = path.join(root, 'project')
      const nested = path.join(project, tc.subDir)
      await mkdir(home, { recursive: true })
      await mkdir(nested, { recursive: true })

      const targets = settingsTargets(tc.agentId, project, () => undefined, home, testPlatform())
      let changes = 0
      const unwatch = watchSettings(
        targets,
        () => {
          changes += 1
        },
        30,
        () => {},
      )

      try {
        const noise = path.join(nested, tc.noiseFile)
        await writeFile(noise, 'lock')
        await unlink(noise)
        await wait(200)
        expect(changes).toBe(0)

        writeSettings(path.join(nested, tc.configFile), tc.content)
        await vi.waitFor(() => expect(changes).toBe(1), { timeout: 10_000 })
      } finally {
        unwatch()
      }
    }
  })

  it('stops startup reconciliation once unwatched', async () => {
    const root = await makeTempDir('kettu-prepared-unwatch-')
    const home = path.join(root, 'home')
    const project = path.join(root, 'project')
    const piDir = path.join(project, '.pi')
    await mkdir(path.join(home, '.pi', 'agent'), { recursive: true })
    await mkdir(project, { recursive: true })

    const targets = settingsTargets('pi', project, () => undefined, home, testPlatform())
    let changes = 0
    const unwatch = watchSettings(
      targets,
      () => {
        changes += 1
      },
      30,
      () => {},
    )

    unwatch()
    await mkdir(piDir, { recursive: true })
    writeSettings(path.join(piDir, 'settings.json'), '{"provider":"openai"}\n')
    await wait(250)
    expect(changes).toBe(0)
  })
})

describe('watchSettings native integration', () => {
  it('lets the draft owner verify content after a metadata-only change', async () => {
    const root = await makeTempDir('kettu-draft-settings-')
    const file = path.join(root, 'models.json')
    await writeFile(file, '{}')
    const changed = vi.fn()
    const warn = vi.fn()
    const stop = watchSettings([{ dir: root, names: ['models.json'] }], changed, 20, warn, {
      metadataOnly: true,
    })
    try {
      await utimes(file, 1_700_000_000, 1_700_000_000)
      await vi.waitFor(() => expect(changed).toHaveBeenCalledTimes(1), { timeout: 3000 })
      expect(warn).not.toHaveBeenCalled()
    } finally {
      stop()
    }
  })

  it('uses one session for all targets, filters names with win32 casing, dedupes identical writes, and attaches child dirs', async () => {
    const root = await makeTempDir('kettu-prepared-native-')
    const home = path.join(root, 'home')
    const project = path.join(root, 'project')
    const piDir = path.join(project, '.pi')
    const settingsFile = path.join(piDir, 'settings.json')
    await mkdir(path.join(home, '.pi', 'agent'), { recursive: true })
    await mkdir(project, { recursive: true })

    const targets = [
      { dir: path.join(home, '.pi', 'agent'), names: ['settings.json', 'models.json'] },
      { dir: project, names: ['.pi'] },
      { dir: piDir, names: ['settings.json'] },
    ]
    const fake = createFakeNativeKernel()
    let changes = 0
    const logs: string[] = []
    const unwatch = watchSettings(
      targets,
      () => {
        changes += 1
      },
      20,
      (message) => logs.push(message),
      { nativeWatch: fake.kernel, platform: 'win32' },
    )

    try {
      await vi.waitFor(() => expect(fake.handles).toHaveLength(1))
      expect(fake.handles[0]!.options.targets).toEqual([
        { id: '0', path: targets[0]!.dir, recursive: false, required: false, watchMissing: true },
        { id: '1', path: targets[1]!.dir, recursive: false, required: false, watchMissing: true },
        { id: '2', path: targets[2]!.dir, recursive: false, required: false, watchMissing: true },
      ])

      // Unrelated lockfile event is ignored without reading or firing.
      fake.handles[0]!.emit({
        kind: 'change',
        entries: [{ targetId: '2', path: 'settings.json.lock' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await wait(60)
      expect(changes).toBe(0)
      expect(fake.handles[0]!.targetUpdates).toHaveLength(0)

      // Parent dir seeing `.PI` on win32 refreshes targets on the same session without firing on an empty dir.
      await mkdir(piDir, { recursive: true })
      fake.handles[0]!.emit({
        kind: 'change',
        entries: [{ targetId: '1', path: '.PI' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await vi.waitFor(() => expect(fake.handles[0]!.targetUpdates).toHaveLength(1))
      expect(fake.handles).toHaveLength(1)
      await wait(60)
      expect(changes).toBe(0)

      // Case-insensitive match on win32 fires on real content change and ignores identical rewrites.
      await writeFile(settingsFile, '{"model":"a"}\n')
      fake.handles[0]!.emit({
        kind: 'change',
        entries: [{ targetId: '2', path: 'SETTINGS.JSON' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await vi.waitFor(() => expect(changes).toBe(1), { timeout: 2000 })
      expect(fake.handles[0]!.targetUpdates).toHaveLength(1)

      await writeFile(settingsFile, '{"model":"a"}\n')
      fake.handles[0]!.emit({
        kind: 'change',
        entries: [{ targetId: '2', path: 'settings.json' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await wait(80)
      expect(changes).toBe(1)
      expect(logs).toHaveLength(0)
    } finally {
      unwatch()
    }
    expect(fake.handles[0]!.closed).toBe(true)
  })

  it('verifies edits made during async open and cancels cleanly when closed before open resolves', async () => {
    const root = await makeTempDir('kettu-prepared-native-async-')
    const project = path.join(root, 'project')
    const settingsFile = path.join(project, '.fake-agent.json')
    await mkdir(project, { recursive: true })
    await writeFile(settingsFile, '{"v":1}\n')
    const targets = [{ dir: project, names: ['.fake-agent.json'] }]

    let releaseFirst: (() => void) | null = null
    const firstFake = createFakeNativeKernel(async () => {
      await new Promise<void>((resolve) => {
        releaseFirst = resolve
      })
    })
    let firstChanges = 0
    const unwatchFirst = watchSettings(
      targets,
      () => {
        firstChanges += 1
      },
      20,
      () => {},
      { nativeWatch: firstFake.kernel, platform: 'linux' },
    )

    try {
      await vi.waitFor(() => expect(releaseFirst).not.toBeNull())
      // Edit lands before native open finishes; post-ready verification must catch it.
      await writeFile(settingsFile, '{"v":2}\n')
      releaseFirst!()
      await vi.waitFor(() => expect(firstChanges).toBe(1), { timeout: 2000 })

      // Non-win32 platforms keep case-sensitive name matching.
      await writeFile(settingsFile, '{"v":3}\n')
      firstFake.handles[0]!.emit({
        kind: 'change',
        entries: [{ targetId: '0', path: '.FAKE-AGENT.JSON' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await wait(80)
      expect(firstChanges).toBe(1)
    } finally {
      unwatchFirst()
    }

    let releaseSecond: (() => void) | null = null
    const secondFake = createFakeNativeKernel(async () => {
      await new Promise<void>((resolve) => {
        releaseSecond = resolve
      })
    })
    let secondChanges = 0
    const unwatchSecond = watchSettings(
      targets,
      () => {
        secondChanges += 1
      },
      20,
      () => {},
      { nativeWatch: secondFake.kernel, platform: 'linux' },
    )

    await vi.waitFor(() => expect(releaseSecond).not.toBeNull())
    await writeFile(settingsFile, '{"v":4}\n')
    unwatchSecond()
    releaseSecond!()
    await vi.waitFor(() => expect(secondFake.handles).toHaveLength(1))
    await vi.waitFor(() => expect(secondFake.handles[0]!.closed).toBe(true))
    await wait(80)
    expect(secondChanges).toBe(0)
  })

  it('reports native errors and open failures without looping target updates', async () => {
    const root = await makeTempDir('kettu-prepared-native-err-')
    const project = path.join(root, 'project')
    const piDir = path.join(project, '.pi')
    await mkdir(project, { recursive: true })
    const targets = [
      { dir: project, names: ['.pi'] },
      { dir: piDir, names: ['settings.json'] },
    ]

    const fake = createFakeNativeKernel()
    let changes = 0
    const logs: string[] = []
    const unwatch = watchSettings(
      targets,
      () => {
        changes += 1
      },
      20,
      (message) => logs.push(message),
      { nativeWatch: fake.kernel },
    )

    try {
      await vi.waitFor(() => expect(fake.handles).toHaveLength(1))

      // Non-fatal error with rescan logs once and must not call updateTargets (prevents warning loops).
      fake.handles[0]!.emit({
        kind: 'error',
        entries: [],
        truncated: false,
        rescan: true,
        fatal: false,
        message: 'PermissionDenied',
      })
      await wait(60)
      expect(logs).toHaveLength(1)
      expect(logs[0]).toContain('PermissionDenied')
      expect(fake.handles[0]!.targetUpdates).toHaveLength(0)
      expect(changes).toBe(0)

      // Fatal error logs, closes the handle, and ignores later events.
      fake.handles[0]!.emit({
        kind: 'error',
        entries: [],
        truncated: false,
        rescan: false,
        fatal: true,
        message: 'System file watch limit reached',
      })
      expect(fake.handles[0]!.closed).toBe(true)
      expect(logs).toHaveLength(2)
      expect(logs[1]).toContain('System file watch limit reached')

      fake.handles[0]!.emit({
        kind: 'change',
        entries: [{ targetId: '0', path: '.pi' }],
        truncated: false,
        rescan: false,
        fatal: false,
      })
      await wait(60)
      expect(fake.handles[0]!.targetUpdates).toHaveLength(0)
    } finally {
      unwatch()
    }

    const openErrors: string[] = []
    const failingKernel: NativeWatchKernel = {
      async openWatch() {
        throw new Error('No watchable target directories found')
      },
    }
    const unwatchFailed = watchSettings(
      targets,
      () => {},
      20,
      (message) => openErrors.push(message),
      { nativeWatch: failingKernel },
    )
    await vi.waitFor(() => expect(openErrors).toHaveLength(1))
    expect(openErrors[0]).toContain('No watchable target directories found')
    unwatchFailed()
  })
})
