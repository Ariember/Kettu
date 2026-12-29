// Run alone with `node native/desktop/preview/live-plugin-system.test.mjs`.
// Uses only injected OS command/worker doubles; never shows real notifications,
// overwrites clipboard, opens external apps, or registers OS hotkeys.
import assert from 'node:assert/strict'
import console from 'node:console'
import { EventEmitter } from 'node:events'
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { PassThrough } from 'node:stream'

const PLUGIN_A = 'p00000000000a'
const PLUGIN_B = 'p00000000000b'
const SECRET_CANARY = 'secret-plugin-system-canary-4419'

function makeSettings(overrides = {}) {
  const soundEvents = []
  const snap = {
    appearance: { pluginSlots: {} },
    notifications: {
      plugins: true,
      pluginKinds: {},
      ...(overrides.notifications ?? {}),
    },
    shortcuts: {
      overrides: {},
      toggleWindow: 'Mod+Shift+Space',
      captureArea: '',
      captureAreaGlobal: false,
      ...(overrides.shortcuts ?? {}),
    },
    computerUse: {
      enabled: false,
      allowRemoteAgentAutomation: false,
      allowedApps: [],
      pauseOnUse: true,
      stopShortcut: '',
      ...(overrides.computerUse ?? {}),
    },
  }
  return {
    soundEvents,
    snap,
    settings: {
      snapshot: () => snap,
      notifications: {
        handle(message) {
          soundEvents.push(message)
          return true
        },
      },
    },
  }
}

function makeFakeHost(mode = 'bridge') {
  const results = []
  const events = []
  const waiters = new Map()
  const recordResult = (callId, answer) => {
    results.push({ callId, answer })
    const resolve = waiters.get(callId)
    if (resolve) {
      waiters.delete(callId)
      resolve(answer)
    }
  }
  const waitFor = (callId) => {
    const existing = results.find((entry) => entry.callId === callId)
    if (existing) return Promise.resolve(existing.answer)
    return new Promise((resolve) => waiters.set(callId, resolve))
  }
  const host =
    mode === 'direct'
      ? {
          pluginSystemResult: recordResult,
          pluginSystemEvent: (event) => events.push(event),
        }
      : {
          pluginSystem: {
            answered: recordResult,
            happened: (event) => events.push(event),
          },
        }
  return { host, results, events, waitFor }
}

function makeFakeWorkerProcess({ failHotkeyVk = null, hangOnQuit = false } = {}) {
  const proc = new EventEmitter()
  proc.stdin = new PassThrough()
  proc.stdout = new PassThrough()
  proc.exitCode = null
  proc.signalCode = null
  proc.killed = false
  const commands = []
  const registeredIds = new Map()
  const shownNotices = new Map()

  proc.kill = () => {
    if (proc.killed) return true
    proc.killed = true
    proc.signalCode = 'SIGTERM'
    queueMicrotask(() => {
      proc.emit('exit', null, 'SIGTERM')
      proc.emit('close', null, 'SIGTERM')
    })
    return true
  }

  let buf = ''
  proc.stdin.setEncoding('utf8')
  proc.stdin.on('data', (chunk) => {
    buf += chunk
    let idx = buf.indexOf('\n')
    while (idx !== -1) {
      const line = buf.slice(0, idx).trim()
      buf = buf.slice(idx + 1)
      if (!line) {
        idx = buf.indexOf('\n')
        continue
      }
      commands.push(line)
      const parts = line.split(' ')
      const op = parts[0]
      if (op === 'QUIT') {
        if (!hangOnQuit) {
          proc.exitCode = 0
          queueMicrotask(() => {
            proc.emit('exit', 0, null)
            proc.emit('close', 0, null)
          })
        }
      } else if (op === 'HOTKEY_REG') {
        const [, reqId, id, mods, vk] = parts
        const ok = failHotkeyVk === null || Number(vk) !== failHotkeyVk
        if (ok) registeredIds.set(Number(id), { mods: Number(mods), vk: Number(vk) })
        proc.stdout.write(`REPLY ${reqId} ${ok ? 1 : 0}\n`)
      } else if (op === 'HOTKEY_UNREG') {
        const [, reqId, id] = parts
        registeredIds.delete(Number(id))
        proc.stdout.write(`REPLY ${reqId} 1\n`)
      } else if (op === 'NOTIFY_SHOW') {
        const [, reqId, id, titleB64, bodyB64] = parts
        const title = titleB64 === '-' ? '' : Buffer.from(titleB64, 'base64').toString('utf8')
        const body = bodyB64 === '-' ? '' : Buffer.from(bodyB64, 'base64').toString('utf8')
        shownNotices.set(Number(id), { title, body })
        proc.stdout.write(`REPLY ${reqId} 1\n`)
      } else if (op === 'NOTIFY_CLOSE') {
        const [, reqId, id] = parts
        shownNotices.delete(Number(id))
        proc.stdout.write(`REPLY ${reqId} 1\n`)
      } else if (op === 'FOCUS_PID') {
        const [, reqId] = parts
        proc.stdout.write(`REPLY ${reqId} 1\n`)
      }
      idx = buf.indexOf('\n')
    }
  })

  // Emit READY asynchronously after spawn.
  queueMicrotask(() => proc.stdout.write('READY\n'))

  return {
    proc,
    commands,
    registeredIds,
    shownNotices,
    triggerHotkey(id) {
      proc.stdout.write(`HOTKEY ${id}\n`)
    },
    clickNotice(id) {
      shownNotices.delete(id)
      proc.stdout.write(`NOTIFY_CLICK ${id}\n`)
    },
    closeNotice(id) {
      shownNotices.delete(id)
      proc.stdout.write(`NOTIFY_CLOSE ${id}\n`)
    },
  }
}

export async function verifyLivePluginSystem(mod, osMod) {
  const { LivePluginSystem, answerUnboundPluginSystemCall } = mod
  {
    const desktop = new mod.PluginDesktopBridge()
    const requests = []
    desktop.bind((request) => requests.push(request))
    const mac = desktop.options('darwin', {})
    assert.equal(mac.supports.shortcuts(), true)
    assert.equal(desktop.options('linux', { DISPLAY: ':0' }).supports.shortcuts(), true)
    assert.equal(
      desktop.options('linux', { DISPLAY: ':0', WAYLAND_DISPLAY: 'wl' }).supports.shortcuts(),
      false,
    )
    const events = []
    const registration = mac.registry.register('Cmd+Shift+K', () => events.push('key'))
    const { key } = requests.shift()
    assert.equal(desktop.receive({ key, event: 'pressed' }), false)
    desktop.receive({ key, event: 'ready' })
    assert.equal(desktop.receive({ key, event: 'closed' }), false)
    assert.equal(await registration, true)
    desktop.receive({ key, event: 'pressed' })
    mac.registry.unregister('Cmd+Shift+K')
    assert.deepEqual(requests.shift(), { op: 'release', key })
    desktop.receive({ key, event: 'pressed' })
    for (const event of ['clicked', 'closed']) {
      const pending = mac.notify(
        { title: 'Title', plugin: 'Example', body: 'Text' },
        {
          clicked: () => events.push('clicked'),
          closed: () => events.push('closed'),
        },
      )
      const request = requests.shift()
      desktop.receive({ key: request.key, event: 'ready' })
      assert.ok(await pending)
      assert.equal(desktop.receive({ key: request.key, event: 'pressed' }), false)
      desktop.receive({ key: request.key, event })
      desktop.receive({ key: request.key, event: 'clicked' })
    }
    assert.deepEqual(events, ['key', 'clicked', 'closed'])
    const pending = mac.registry.register('Cmd+Shift+L', () => assert.fail())
    desktop.close()
    assert.equal(await pending, false)
    assert.equal(mac.supports.shortcuts(), false)
  }
  {
    const desktop = new mod.PluginDesktopBridge()
    const bridge = desktop.options('win32', {})
    assert.equal(bridge.registry, undefined)
    assert.equal(bridge.notify, undefined)
    const { settings, snap, soundEvents } = makeSettings()
    const { host, waitFor } = makeFakeHost('notice-kind')
    const requests = []
    const shown = []
    let focused = true
    let available = true
    const live = new LivePluginSystem(settings, {
      ...bridge,
      platform: 'win32',
      env: {},
      supports: { notify: () => true, shortcuts: () => false },
      notify: (words) => {
        if (!available) return null
        shown.push(words.title)
        return { close() {} }
      },
    })
    desktop.bind((request) => {
      requests.push(request)
      if (request.op === 'noticeBackground') {
        desktop.receive({ key: request.key, event: focused ? 'failed' : 'ready' })
      }
    })
    assert.deepEqual(requests, [])
    desktop.announceSupport()
    assert.equal(requests[0].op, 'noticeSupport')
    assert.equal(requests[0].enabled, true)
    const send = async (callId, noticeKind = 'deploy') => {
      live.handle(host, {
        type: 'host:plugin-system',
        callId,
        call: {
          kind: 'notify',
          pluginId: PLUGIN_A,
          plugin: 'Example',
          id: 'notice-' + callId,
          noticeKind,
          title: 'Release ' + callId,
          body: SECRET_CANARY,
          answers: false,
        },
      })
      return waitFor(callId)
    }
    const kind = PLUGIN_A + '/deploy'
    snap.appearance.pluginSlots[kind] = false
    assert.deepEqual(await send(70), { ok: true, value: false })
    delete snap.appearance.pluginSlots[kind]
    snap.notifications.pluginKinds[kind] = { when: 'background', sound: 'chime' }
    assert.deepEqual(await send(71), { ok: true, value: false })
    assert.deepEqual(shown, [])
    focused = false
    assert.deepEqual(await send(72), { ok: true, value: true })
    assert.equal(requests.at(-1).op, 'noticeTone')
    assert.equal(requests.at(-1).preset, 'chime')
    focused = true
    snap.notifications.pluginKinds[kind] = { sound: 'none' }
    assert.deepEqual(await send(73), { ok: true, value: true })
    assert.deepEqual(soundEvents, [])
    assert.deepEqual(await send(74, 'other'), { ok: true, value: true })
    assert.deepEqual(soundEvents, [{ type: 'host:sound', scenario: 'turnEnded' }])
    available = false
    snap.notifications.pluginKinds[kind] = { sound: 'chime' }
    assert.deepEqual(await send(75), { ok: true, value: false })
    assert.deepEqual(shown, ['Release 72', 'Release 73', 'Release 74'])
    assert.equal(requests.filter((r) => r.op === 'noticeTone').length, 1)
    assert.equal(JSON.stringify(requests).includes(SECRET_CANARY), false)
    await live.close()
    desktop.close()
  }
  const { acceleratorToWindowsHotKey, WindowsPluginSystemWorker } = osMod

  // 1. Windows accelerator -> Win32 RegisterHotKey mapping.
  {
    assert.deepEqual(acceleratorToWindowsHotKey('Control+Shift+K'), {
      modifiers: 0x0002 | 0x0004 | 0x4000,
      vk: 0x4b,
    })
    assert.deepEqual(acceleratorToWindowsHotKey('Control+Alt+F9'), {
      modifiers: 0x0002 | 0x0001 | 0x4000,
      vk: 0x78,
    })
    assert.deepEqual(acceleratorToWindowsHotKey('Alt+Shift+Space'), {
      modifiers: 0x0001 | 0x0004 | 0x4000,
      vk: 0x20,
    })
    assert.deepEqual(acceleratorToWindowsHotKey('Control+Alt+Shift+.'), {
      modifiers: 0x0002 | 0x0001 | 0x0004 | 0x4000,
      vk: 0xbe,
    })
    assert.equal(acceleratorToWindowsHotKey('K'), null)
    assert.equal(acceleratorToWindowsHotKey('Cmd+Shift+K'), null)
    assert.equal(acceleratorToWindowsHotKey('Control+Control+K'), null)
    assert.equal(acceleratorToWindowsHotKey('Control+Shift+Unknown'), null)
  }

  // 2. Unbound fallback refuses all calls with withoutDesktop (abilities -> NO_SYSTEM).
  {
    const { host, results } = makeFakeHost('bridge')
    assert.equal(answerUnboundPluginSystemCall(host, { type: 'host:ready' }), false)
    assert.equal(
      answerUnboundPluginSystemCall(host, {
        type: 'host:plugin-system',
        callId: 1,
        call: { kind: 'abilities' },
      }),
      true,
    )
    assert.equal(
      answerUnboundPluginSystemCall(host, {
        type: 'host:plugin-system',
        callId: 2,
        call: { kind: 'clipboard-read' },
      }),
      true,
    )
    assert.deepEqual(results[0], {
      callId: 1,
      answer: {
        ok: true,
        value: { notify: false, open: false, clipboard: false, shortcuts: false },
      },
    })
    assert.equal(results[1].callId, 2)
    assert.equal(results[1].answer.ok, false)
  }

  // 3. Full Windows end-to-end flow over mock STA worker + mock OS command runner:
  //    abilities, notifications (click -> event & showKettu, sound cue, settings opt-out),
  //    open-url (stdin only, no argv leak), clipboard read/write + concealed refusal,
  //    global shortcuts (register, conflict, trigger, unregister, close cleanup).
  {
    const { settings, soundEvents, snap } = makeSettings()
    const { host, events, waitFor } = makeFakeHost('bridge')
    const osCommands = []
    let workerInstance = null
    let clipboardState = 'hello 中文'
    let clipboardConcealed = false

    const live = new LivePluginSystem(settings, {
      platform: 'win32',
      env: { SystemRoot: 'C:\\Windows', PATHEXT: '.COM;.EXE;.BAT;.CMD' },
      parentPid: 4242,
      fileExists: async () => true,
      spawnWorker: (cmd, args) => {
        assert.match(cmd, /powershell\.exe$/i)
        assert.ok(args.includes('-STA'))
        workerInstance = makeFakeWorkerProcess({ failHotkeyVk: 0x54 }) // 'T' taken by OS
        return workerInstance.proc
      },
      runCommand: async (req) => {
        osCommands.push(req)
        const joinedArgs = req.args.join(' ')
        // Sensitive data must never appear in argv.
        assert.equal(joinedArgs.includes(SECRET_CANARY), false)
        assert.equal(joinedArgs.includes('example.com'), false)

        if (joinedArgs.includes('KettuWinOpenUrl')) {
          const decoded = JSON.parse(Buffer.from(req.stdin, 'base64').toString('utf8'))
          assert.equal(typeof decoded.url, 'string')
          return { stdout: 'KETTU_URL_OK', stderr: '' }
        }
        if (joinedArgs.includes('KettuWinClipRead')) {
          if (clipboardConcealed) return { stdout: 'KETTU_CLIP_CONCEALED', stderr: '' }
          return {
            stdout: `KETTU_CLIP_OK:${Buffer.from(clipboardState, 'utf8').toString('base64')}`,
            stderr: '',
          }
        }
        if (joinedArgs.includes('KettuWinClipWrite')) {
          const decoded = JSON.parse(Buffer.from(req.stdin, 'base64').toString('utf8'))
          clipboardState = decoded.text
          return { stdout: 'KETTU_CLIP_WRITE_OK', stderr: '' }
        }
        if (joinedArgs.includes('KettuWinOpen')) {
          return { stdout: 'KETTU_OPEN_OK', stderr: '' }
        }
        throw new Error('unexpected_command')
      },
    })

    // Non-plugin-system messages return false.
    assert.equal(live.handle(host, { type: 'host:ready' }), false)

    // Worker stays lazy until notify/shortcut/focus is actually needed.
    assert.equal(
      live.handle(host, { type: 'host:plugin-system', callId: 1, call: { kind: 'abilities' } }),
      true,
    )
    assert.deepEqual(await waitFor(1), {
      ok: true,
      value: { notify: true, open: true, clipboard: true, shortcuts: true },
    })
    assert.equal(workerInstance, null)

    // Open URL passes URL on stdin, never argv.
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 2,
      call: { kind: 'open-url', url: `https://example.com/?token=${SECRET_CANARY}` },
    })
    assert.deepEqual(await waitFor(2), { ok: true, value: null })
    assert.equal(osCommands.length, 1)
    assert.equal(osCommands[0].args.join(' ').includes(SECRET_CANARY), false)
    assert.equal(
      JSON.parse(Buffer.from(osCommands[0].stdin, 'base64').toString('utf8')).url,
      `https://example.com/?token=${SECRET_CANARY}`,
    )

    // Clipboard write & read (including UTF-8 and concealed password block).
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 3,
      call: { kind: 'clipboard-write', text: `copy-${SECRET_CANARY}-中文` },
    })
    assert.deepEqual(await waitFor(3), { ok: true, value: null })
    assert.equal(clipboardState, `copy-${SECRET_CANARY}-中文`)

    live.handle(host, {
      type: 'host:plugin-system',
      callId: 4,
      call: { kind: 'clipboard-read' },
    })
    assert.deepEqual(await waitFor(4), { ok: true, value: `copy-${SECRET_CANARY}-中文` })

    clipboardConcealed = true
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 5,
      call: { kind: 'clipboard-read' },
    })
    const concealedAns = await waitFor(5)
    assert.equal(concealedAns.ok, false)
    assert.equal(JSON.stringify(concealedAns).includes(SECRET_CANARY), false)
    clipboardConcealed = false

    // Notification: respects notifications.plugins setting, plays sound cue, routes click -> event or showKettu.
    snap.notifications.plugins = false
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 6,
      call: {
        kind: 'notify',
        pluginId: PLUGIN_A,
        plugin: 'Mail',
        id: 'n1',
        title: 'Muted',
        body: SECRET_CANARY,
        answers: true,
      },
    })
    assert.deepEqual(await waitFor(6), { ok: true, value: false })
    assert.equal(soundEvents.length, 0)
    assert.equal(workerInstance, null)

    snap.notifications.plugins = true
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 7,
      call: {
        kind: 'notify',
        pluginId: PLUGIN_A,
        plugin: 'Mail',
        id: 'n1',
        title: 'New mail',
        body: SECRET_CANARY,
        answers: true,
      },
    })
    assert.deepEqual(await waitFor(7), { ok: true, value: true })
    assert.equal(soundEvents.length, 1)
    assert.deepEqual(soundEvents[0], { type: 'host:sound', scenario: 'turnEnded' })
    assert.ok(workerInstance)
    const firstNoticeId = [...workerInstance.shownNotices.keys()][0]
    assert.equal(workerInstance.shownNotices.get(firstNoticeId).title, 'Mail \u00b7 New mail')
    assert.equal(workerInstance.shownNotices.get(firstNoticeId).body, SECRET_CANARY)

    // Clicking notification with answers=true dispatches plugin-system-event.
    workerInstance.clickNotice(firstNoticeId)
    await new Promise((r) => setTimeout(r, 10))
    assert.deepEqual(events, [{ kind: 'notification-clicked', pluginId: PLUGIN_A, id: 'n1' }])

    // Notification with empty body still displays non-empty szInfo and answers=false calls FOCUS_PID.
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 8,
      call: {
        kind: 'notify',
        pluginId: PLUGIN_A,
        plugin: 'Mail',
        id: 'n2',
        title: 'Ping',
        body: '',
        answers: false,
      },
    })
    assert.deepEqual(await waitFor(8), { ok: true, value: true })
    const secondNoticeId = [...workerInstance.shownNotices.keys()][0]
    assert.equal(workerInstance.shownNotices.get(secondNoticeId).title, 'Mail')
    assert.equal(workerInstance.shownNotices.get(secondNoticeId).body, 'Ping')
    workerInstance.clickNotice(secondNoticeId)
    await new Promise((r) => setTimeout(r, 15))
    assert.ok(workerInstance.commands.some((cmd) => /^FOCUS_PID \d+ 4242$/.test(cmd)))

    // Global shortcuts: conflict with Kettu's toggleWindow & default stopShortcut, OS conflict, register, fire, unregister.
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 9,
      call: { kind: 'shortcut-register', pluginId: PLUGIN_A, accelerator: 'Mod+Shift+Space' },
    })
    assert.equal((await waitFor(9)).ok, false)

    live.handle(host, {
      type: 'host:plugin-system',
      callId: 10,
      call: { kind: 'shortcut-register', pluginId: PLUGIN_A, accelerator: 'Control+Alt+Shift+.' },
    })
    assert.equal((await waitFor(10)).ok, false)

    // OS rejects 'T' (vk 0x54).
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 11,
      call: { kind: 'shortcut-register', pluginId: PLUGIN_A, accelerator: 'Mod+Shift+T' },
    })
    assert.equal((await waitFor(11)).ok, false)

    // Register 'Mod+Shift+L' succeeds and triggers plugin-system-event.
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 12,
      call: { kind: 'shortcut-register', pluginId: PLUGIN_A, accelerator: 'Mod+Shift+L' },
    })
    assert.deepEqual(await waitFor(12), { ok: true, value: null })
    assert.equal(workerInstance.registeredIds.size, 1)
    const hotkeyId = [...workerInstance.registeredIds.keys()][0]
    workerInstance.triggerHotkey(hotkeyId)
    await new Promise((r) => setTimeout(r, 10))
    assert.deepEqual(events.at(-1), {
      kind: 'shortcut',
      pluginId: PLUGIN_A,
      accelerator: 'Mod+Shift+L',
    })

    // Second plugin cannot steal it.
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 13,
      call: { kind: 'shortcut-register', pluginId: PLUGIN_B, accelerator: 'Mod+Shift+L' },
    })
    assert.equal((await waitFor(13)).ok, false)

    // Close unregisters hotkey and sends QUIT to worker process.
    await live.close()
    assert.ok(workerInstance.commands.includes('QUIT'))
    assert.equal(workerInstance.registeredIds.size, 0)

    // Calls after close settle immediately with error.
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 14,
      call: { kind: 'abilities' },
    })
    assert.deepEqual(await waitFor(14), { ok: false, error: 'Kettu is closing' })
  }

  // 4. Real filesystem open-file checks: allows regular text inside root, blocks outside/symlink/exe/cmd/js.
  {
    const root = await mkdtemp(path.join(tmpdir(), 'kettu-ps-open-'))
    const outside = await mkdtemp(path.join(tmpdir(), 'kettu-ps-out-'))
    try {
      const safeFile = path.join(root, 'notes.md')
      const cmdFile = path.join(root, 'run.cmd')
      const jsFile = path.join(root, 'tool.js')
      const subDir = path.join(root, 'folder')
      const outsideFile = path.join(outside, 'secret.txt')
      await writeFile(safeFile, 'hello', 'utf8')
      await writeFile(cmdFile, '@echo off', 'utf8')
      await writeFile(jsFile, 'console.log(1)', 'utf8')
      await mkdir(subDir)
      await writeFile(outsideFile, SECRET_CANARY, 'utf8')

      let symlinkCreated = false
      const escapeLink = path.join(root, 'escape.txt')
      try {
        await symlink(outsideFile, escapeLink)
        symlinkCreated = true
      } catch {
        // Windows without Developer Mode may refuse file symlinks; skip only that sub-check.
      }

      const opened = []
      const { settings } = makeSettings()
      const { host, waitFor } = makeFakeHost('direct')
      const live = new LivePluginSystem(settings, {
        platform: process.platform,
        env: { ...process.env, PATHEXT: '.COM;.EXE;.BAT;.CMD;.PS1' },
        fileExists: async () => true,
        runCommand: async (req) => {
          if (process.platform === 'win32') {
            const payload = JSON.parse(Buffer.from(req.stdin, 'base64').toString('utf8'))
            opened.push(payload.path)
            return { stdout: 'KETTU_OPEN_OK', stderr: '' }
          }
          opened.push(req.stdin ? JSON.parse(req.stdin).path : req.args.at(-1))
          return { stdout: 'KETTU_OPEN_OK', stderr: '' }
        },
      })

      live.handle(host, {
        type: 'host:plugin-system',
        callId: 101,
        call: { kind: 'open-file', path: safeFile, root },
      })
      assert.deepEqual(await waitFor(101), { ok: true, value: null })
      assert.equal(opened.length, 1)

      for (const [idx, badPath] of [
        [102, cmdFile],
        [103, jsFile],
        [104, subDir],
        [105, outsideFile],
        ...(symlinkCreated ? [[106, escapeLink]] : []),
      ]) {
        live.handle(host, {
          type: 'host:plugin-system',
          callId: idx,
          call: { kind: 'open-file', path: badPath, root },
        })
        const ans = await waitFor(idx)
        assert.equal(ans.ok, false, `Expected refusal for ${badPath}`)
        assert.equal(JSON.stringify(ans).includes(root), false)
        assert.equal(JSON.stringify(ans).includes(outside), false)
      }
      assert.equal(opened.length, 1)
      await live.close()
    } finally {
      await rm(root, { recursive: true, force: true })
      await rm(outside, { recursive: true, force: true })
    }
  }

  // 5. Hung worker force-killed on close() and in-flight calls settled exact-once.
  {
    let hung = null
    const worker = new WindowsPluginSystemWorker({
      env: { SystemRoot: 'C:\\Windows' },
      fileExists: async () => true,
      shutdownTimeoutMs: 40,
      spawnWorker: () => {
        hung = makeFakeWorkerProcess({ hangOnQuit: true })
        return hung.proc
      },
    })
    const regId = await worker.registerHotKey({ modifiers: 0x4006, vk: 0x4b }, () => undefined)
    assert.ok(regId !== null)
    await worker.close()
    assert.equal(hung.proc.killed, true)
  }

  {
    let releaseRead
    const { settings } = makeSettings()
    const { host, results } = makeFakeHost('bridge')
    const live = new LivePluginSystem(settings, {
      platform: 'win32',
      clipboard: {
        readText: () =>
          new Promise((resolve) => {
            releaseRead = resolve
          }),
        writeText: async () => undefined,
      },
    })
    live.handle(host, {
      type: 'host:plugin-system',
      callId: 501,
      call: { kind: 'clipboard-read' },
    })
    const closing = live.close()
    assert.equal(results.length, 1)
    assert.deepEqual(results[0], {
      callId: 501,
      answer: { ok: false, error: 'Kettu is closing' },
    })
    releaseRead('late-value')
    await closing
    // Must never settle callId twice.
    assert.equal(results.length, 1)
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-plugin-system-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      [
        `export * as liveMod from ${JSON.stringify(path.join(import.meta.dirname, 'live-plugin-system.ts'))}`,
        `export * as osMod from ${JSON.stringify(path.join(import.meta.dirname, 'live-plugin-system-os.ts'))}`,
      ].join('\n') + '\n',
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLivePluginSystem(module.liveMod, module.osMod)
    console.log('Live plugin system checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
