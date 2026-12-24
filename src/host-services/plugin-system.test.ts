import { describe, expect, it, vi } from 'vitest'
import { PLUGIN_CLIPBOARD_CHARS, type PluginSystemEvent } from '@shared/plugin-system'
import {
  formatPluginNotificationTitle,
  isWaylandSession,
  openPluginFile,
  PluginSystem,
  stopAccelerator,
  type PluginSystemDeps,
} from './plugin-system'

const A = 'p00000000000a'
const B = 'p00000000000b'

function setup(over: Partial<PluginSystemDeps> = {}) {
  const taken = new Set<string>()
  const pressed = new Map<string, () => void>()
  const told: PluginSystemEvent[] = []
  const notices: {
    title: string
    body: string
    plugin: string
    clicked(): void
    closed(): void
    close: ReturnType<typeof vi.fn>
  }[] = []
  const deps: PluginSystemDeps = {
    platform: 'darwin',
    supports: { notify: () => true, shortcuts: () => true },
    notify: ({ title, body, plugin }, { clicked, closed }) => {
      const close = vi.fn()
      notices.push({ title, body, plugin, clicked, closed, close })
      return { close }
    },
    openUrl: vi.fn(() => Promise.resolve()),
    openFile: vi.fn(() => Promise.resolve()),
    clipboard: {
      readText: () => Promise.resolve('held'),
      writeText: vi.fn(() => Promise.resolve()),
      has: () => Promise.resolve(false),
    },
    registry: {
      register: (accelerator, run) => {
        if (taken.has(accelerator)) return false
        pressed.set(accelerator, run)
        return true
      },
      unregister: (accelerator) => void pressed.delete(accelerator),
      isRegistered: (accelerator) => pressed.has(accelerator),
    },
    ownShortcuts: () => ({
      overrides: {},
      toggleWindow: 'Mod+Shift+Space',
      captureArea: '',
      stop: 'Control+Alt+Escape',
    }),
    tell: (event) => told.push(event),
    showKettu: vi.fn(),
    ...over,
  }
  const system = new PluginSystem(deps)
  const hold = (pluginId: string, accelerator: string) =>
    system.run({ kind: 'shortcut-register', pluginId, accelerator })
  return { system, deps, taken, pressed, told, notices, hold }
}

describe('host-services plugin-system', () => {
  it('reports abilities accurately and refuses unknown or unsafe calls', async () => {
    const { system, deps } = setup({
      supports: { notify: () => false, shortcuts: () => true },
    })
    expect(await system.run({ kind: 'abilities' })).toEqual({
      ok: true,
      value: { notify: false, open: true, clipboard: true, shortcuts: true },
    })

    for (const call of [
      null,
      { kind: 'open-url', url: 'file:///etc/passwd' },
      { kind: 'open-url', url: 'javascript:alert(1)' },
      { kind: 'open-url', url: 'https://user:pass@example.com/secret' },
      { kind: 'open-url', url: 'mailto:a@b.com?attach=/etc/passwd' },
      { kind: 'exec', path: '/bin/sh' },
      { kind: 'open-file', path: '/project/a.txt' },
    ]) {
      expect(await system.run(call)).toMatchObject({ ok: false })
    }
    expect(deps.openUrl).not.toHaveBeenCalled()
    expect(deps.openFile).not.toHaveBeenCalled()
  })

  it('opens safe URLs and scrubs file-opener errors without leaking paths', async () => {
    const secretPath = '/Users/alice/private-vault/run.command'
    const { system, deps } = setup({
      openFile: () => Promise.reject(new Error(`${secretPath} is executable`)),
    })
    expect(await system.run({ kind: 'open-url', url: 'https://example.com/docs' })).toEqual({
      ok: true,
      value: null,
    })
    expect(deps.openUrl).toHaveBeenCalledWith('https://example.com/docs')

    const answer = await system.run({
      kind: 'open-file',
      path: secretPath,
      root: '/Users/alice/private-vault',
    })
    expect(answer).toMatchObject({ ok: false })
    expect(JSON.stringify(answer)).toContain('never a program')
    expect(JSON.stringify(answer)).not.toContain('private-vault')
    expect(JSON.stringify(answer)).not.toContain('run.command')
  })

  it('blocks concealed clipboard entries on macOS and via cross-platform isConcealed', async () => {
    const mac = setup({
      platform: 'darwin',
      clipboard: {
        readText: () => Promise.resolve('hunter2'),
        writeText: () => Promise.resolve(),
        has: (format) => Promise.resolve(format.includes('ConcealedType')),
      },
    })
    const macAnswer = await mac.system.run({ kind: 'clipboard-read' })
    expect(macAnswer).toMatchObject({ ok: false })
    expect(JSON.stringify(macAnswer)).not.toContain('hunter2')

    const win = setup({
      platform: 'win32',
      clipboard: {
        readText: () => Promise.resolve('win-secret-999'),
        writeText: () => Promise.resolve(),
        isConcealed: () => Promise.resolve(true),
      },
    })
    const winAnswer = await win.system.run({ kind: 'clipboard-read' })
    expect(winAnswer).toMatchObject({ ok: false })
    expect(JSON.stringify(winAnswer)).not.toContain('win-secret-999')

    const oversized = setup({
      clipboard: {
        readText: () => Promise.resolve('x'.repeat(PLUGIN_CLIPBOARD_CHARS + 1)),
        writeText: () => Promise.resolve(),
        isConcealed: () => Promise.resolve(false),
      },
    })
    expect(await oversized.system.run({ kind: 'clipboard-read' })).toMatchObject({ ok: false })

    const normal = setup()
    expect(await normal.system.run({ kind: 'clipboard-write', text: 'hello' })).toEqual({
      ok: true,
      value: null,
    })
    expect(normal.deps.clipboard.writeText).toHaveBeenCalledWith('hello')
  })

  it('refuses shortcuts held by Kettu, another app, or another plugin and fires events', async () => {
    const { hold, taken, pressed, told } = setup()
    taken.add('Alt+Cmd+T')
    expect(await hold(A, 'Mod+Shift+Space')).toMatchObject({ ok: false })
    expect(await hold(A, 'Mod+Alt+T')).toMatchObject({ ok: false })
    expect(await hold(A, 'Mod+Shift+L')).toEqual({ ok: true, value: null })
    expect(await hold(A, 'Mod+Shift+L')).toEqual({ ok: true, value: null })
    expect(await hold(B, 'Mod+Shift+L')).toMatchObject({ ok: false })
    expect(pressed.size).toBe(1)
    pressed.values().next().value!()
    expect(told).toEqual([{ kind: 'shortcut', pluginId: A, accelerator: 'Mod+Shift+L' }])
  })

  it('frees shortcuts per plugin, on hostStopped, and cancels in-flight async registrations on dispose', async () => {
    const { system, hold, pressed } = setup()
    await hold(A, 'Mod+Shift+L')
    await hold(A, 'Mod+Shift+U')
    await hold(B, 'Mod+Shift+Alt+J')
    await system.run({ kind: 'shortcut-unregister', pluginId: A })
    expect(pressed.size).toBe(1)
    expect(await hold(B, 'Mod+Shift+L')).toMatchObject({ ok: true })
    await system.hostStopped()
    expect(pressed.size).toBe(0)

    // Async registration cancelled by hostStopped rolls back the OS registration.
    let resolveRegister!: (ok: boolean) => void
    const unregistered: string[] = []
    const asyncSetup = setup({
      platform: 'win32',
      registry: {
        register: () =>
          new Promise<boolean>((resolve) => {
            resolveRegister = resolve
          }),
        unregister: async (accelerator) => {
          unregistered.push(accelerator)
        },
        isRegistered: () => false,
      },
    })
    const pending = asyncSetup.hold(A, 'Mod+Shift+K')
    await asyncSetup.system.hostStopped()
    resolveRegister(true)
    expect(await pending).toEqual({ ok: true, value: null })
    expect(unregistered).toEqual(['Control+Shift+K'])
  })

  it('ignores stale clicks across replacement and host restarts', async () => {
    const { system, notices, told } = setup()
    const call = {
      kind: 'notify',
      pluginId: A,
      plugin: 'Mail',
      id: 'n',
      title: 'New',
      body: '',
      answers: true,
    }
    await system.run(call)
    await system.run(call)
    notices[0]!.clicked()
    expect(told).toEqual([])
    await system.hostStopped()
    expect(notices[1]!.close).toHaveBeenCalledOnce()
    await system.run(call)
    notices[1]!.clicked()
    expect(told).toEqual([])
    notices[2]!.clicked()
    expect(told).toEqual([{ kind: 'notification-clicked', pluginId: A, id: 'n' }])
  })

  it('handles notification replacement, cap eviction, click routing, and user opt-out', async () => {
    const { system, deps, notices, told } = setup()
    const call = { kind: 'notify', pluginId: A, plugin: 'Mail', id: 'n', title: 'One', body: '' }
    expect(await system.run({ ...call, answers: true })).toEqual({ ok: true, value: true })
    expect(await system.run({ ...call, title: 'Two', answers: false })).toMatchObject({ ok: true })
    expect(notices[0]!.close).toHaveBeenCalled()
    notices[1]!.clicked()
    // Duplicate clicks on an already-handled notification are ignored.
    notices[1]!.clicked()
    expect(told).toEqual([])
    expect(deps.showKettu).toHaveBeenCalledOnce()

    await system.run({ ...call, answers: true })
    notices[2]!.clicked()
    expect(told).toEqual([{ kind: 'notification-clicked', pluginId: A, id: 'n' }])

    // Cap at 20 active notifications per plugin: oldest evicted when 21st arrives.
    for (let i = 0; i < 21; i += 1) {
      await system.run({
        kind: 'notify',
        pluginId: B,
        plugin: 'Alerts',
        id: `m-${i}`,
        title: `Title ${i}`,
        body: 'Body',
        answers: true,
      })
    }
    const bNotices = notices.filter((n) => n.plugin === 'Alerts')
    expect(bNotices).toHaveLength(21)
    for (const active of bNotices.slice(1)) expect(active.close).not.toHaveBeenCalled()
    expect(bNotices[0]!.close).toHaveBeenCalledOnce()

    await system.dispose()
    expect(await system.run({ kind: 'abilities' })).toMatchObject({ ok: false })

    const muted = setup({ notify: () => null })
    expect(await muted.system.run({ ...call, answers: true })).toEqual({ ok: true, value: false })
  })

  it('validates local file containment and blocks executables in openPluginFile', async () => {
    const opened: string[] = []
    const okStat = { isFile: () => true, isDirectory: () => false, mode: 0o644 }
    const dirStat = { isFile: () => false, isDirectory: () => true, mode: 0o755 }

    await openPluginFile('C:\\proj\\notes.md', 'C:\\proj', {
      platform: 'win32',
      env: { PATHEXT: '.COM;.EXE;.BAT;.CMD;.PS1' },
      realpath: async (p) => `\\\\?\\${p}`,
      stat: async (p) => (p === 'C:\\proj' ? dirStat : okStat),
      openPath: async (p) => void opened.push(p),
    })
    expect(opened).toEqual(['C:\\proj\\notes.md'])

    // Symlink escaping root must fail.
    await expect(
      openPluginFile('C:\\proj\\link.txt', 'C:\\proj', {
        platform: 'win32',
        realpath: async (p) => (p === 'C:\\proj' ? 'C:\\proj' : 'C:\\outside\\secret.txt'),
        stat: async (p) => (p === 'C:\\proj' ? dirStat : okStat),
        openPath: async () => undefined,
      }),
    ).rejects.toThrow()

    // Executable extension (Windows .cmd / .js / .exe) must fail.
    for (const bad of ['C:\\proj\\run.cmd', 'C:\\proj\\script.js', 'C:\\proj\\app.exe']) {
      await expect(
        openPluginFile(bad, 'C:\\proj', {
          platform: 'win32',
          env: { PATHEXT: '.COM;.EXE;.BAT;.CMD' },
          realpath: async (p) => p,
          stat: async (p) => (p === 'C:\\proj' ? dirStat : okStat),
          openPath: async () => undefined,
        }),
      ).rejects.toThrow()
    }

    // POSIX execute bit on regular file must fail.
    await expect(
      openPluginFile('/proj/readme.txt', '/proj', {
        platform: 'darwin',
        realpath: async (p) => p,
        stat: async (p) =>
          p === '/proj' ? dirStat : { isFile: () => true, isDirectory: () => false, mode: 0o755 },
        openPath: async () => undefined,
      }),
    ).rejects.toThrow()
  })

  it('exposes Wayland, stop-accelerator, and notification title helpers', () => {
    expect(isWaylandSession('win32', { WAYLAND_DISPLAY: 'wayland-0' })).toBe(false)
    expect(isWaylandSession('linux', { XDG_SESSION_TYPE: 'wayland' })).toBe(true)
    expect(isWaylandSession('linux', { XDG_SESSION_TYPE: 'x11', WAYLAND_DISPLAY: 'w0' })).toBe(
      false,
    )
    expect(isWaylandSession('linux', { WAYLAND_DISPLAY: 'wayland-0' })).toBe(true)
    expect(stopAccelerator('', 'win32')).toBe('Control+Alt+Shift+.')
    expect(stopAccelerator('Control+Alt+F9', 'win32')).toBe('Control+Alt+F9')
    expect(formatPluginNotificationTitle('Mail', 'New message')).toBe('Mail \u00b7 New message')
  })
})
