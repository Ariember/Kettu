// Run alone with `node native/desktop/preview/live-browser-external.test.mjs`.
// Uses only mocked loopback sockets and temporary profiles under os.tmpdir();
// never touches any real browser, profile, or user data.
import assert from 'node:assert/strict'
import console from 'node:console'
import { once } from 'node:events'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createConnection } from 'node:net'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { runnerImport } from './host-import.mjs'

async function load(relative) {
  return (
    await runnerImport(path.join(import.meta.dirname, relative), {
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
  ).module
}

async function run() {
  const {
    BrowserConnections,
    ExternalBrowserHost,
    LiveSessionBrowserService,
    registerExternalBrowserHost,
    unregisterExternalBrowserHost,
  } = await load('live-browser.ts')
  const { LiveDesktopCalls } = await load('live-desktop-calls.ts')
  const { LiveSettings } = await load('live-settings.ts')
  const { DEV_BROWSER_EXTENSION_ID } = await load('../../../src/shared/browser-host.ts')
  const { NativeFrameDecoder, packNativeFrame } = await load(
    '../../../src/host-services/browser/extension-framing.ts',
  )
  const { connectDescriptorPath } = await load(
    '../../../src/host-services/browser/native-messaging.ts',
  )

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-browser-ext-'))
  const profile = path.join(root, 'gpui')
  const binary = path.join(root, 'fixture-helper')
  const chromium = path.join(root, '.config', 'google-chrome')
  const env = {
    home: root,
    platform: 'linux',
    xdgDataHome: null,
    xdgConfigHome: null,
    localAppData: null,
  }

  let extHost
  let settingsConnections
  let desktopCalls
  let mockExtSocket

  try {
    await mkdir(profile, { recursive: true })
    await mkdir(chromium, { recursive: true })
    await writeFile(binary, 'fixture-helper', 'utf8')

    const settings = new LiveSettings(profile, 'en')
    await settings.load()

    // 1. Register ExternalBrowserHost and verify BrowserConnections attaches to the SAME
    // ExtensionServer with zero EADDRINUSE conflict.
    extHost = await ExternalBrowserHost.create({
      profile,
      settings: () => settings.snapshot(),
      helperBinaryPath: binary,
      env,
      programs: [],
      transport: 'tcp',
      discoverPort: async () => null,
      originWaitMs: 3_000,
    })
    registerExternalBrowserHost(profile, extHost)

    let connectionChanges = 0
    settingsConnections = new BrowserConnections({
      env,
      profile,
      binary,
      programs: [],
      transport: 'tcp',
      changed: () => {
        connectionChanges++
      },
    })

    const reg = await settingsConnections.handle({
      action: 'browserConnection',
      command: 'register',
      confirmed: true,
    })
    assert.equal(reg.registered, true)
    assert.equal(extHost.extensionServer.isListening, true)

    // 2. Connect a mocked Chrome extension over loopback TCP.
    const descriptorFile = connectDescriptorPath(env)
    const descriptor = await readFile(descriptorFile, 'utf8')
    const port = Number(descriptor.match(/port=(\d+)/)[1])
    const token = descriptor.split('token=')[1].trim()
    mockExtSocket = createConnection({ host: '127.0.0.1', port })
    await once(mockExtSocket, 'connect')

    let welcome = false
    const decoder = new NativeFrameDecoder()
    const send = (msg) => mockExtSocket.write(packNativeFrame(msg))
    mockExtSocket.on('data', (chunk) => {
      for (const msg of decoder.push(chunk)) {
        if (msg.type === 'welcome') welcome = true
        if (msg.type === 'ping') send({ type: 'pong', ts: msg.ts })
        if (msg.type !== 'req') continue
        const params = msg.params ?? {}
        if (msg.method === 'tabs.list') {
          send({
            type: 'reply',
            id: msg.id,
            ok: true,
            result: {
              tabs: [
                {
                  tabId: 7,
                  windowId: 1,
                  title: 'Design Spec',
                  url: 'https://spec.example.com/v1',
                  active: true,
                  groupId: -1,
                  inKettuGroup: false,
                },
                {
                  tabId: 8,
                  windowId: 1,
                  title: 'Private Mail',
                  url: 'https://mail.example.com/inbox',
                  active: false,
                  groupId: -1,
                  inKettuGroup: false,
                },
              ],
            },
          })
        } else if (msg.method === 'cdp.attach') {
          send({ type: 'reply', id: msg.id, ok: true, result: { attached: true } })
        } else if (msg.method === 'cdp.detach') {
          send({ type: 'reply', id: msg.id, ok: true, result: { detached: true } })
        } else if (msg.method === 'overlay.update' || msg.method === 'overlay.setInjecting') {
          send({ type: 'reply', id: msg.id, ok: true, result: { ok: true } })
        } else if (msg.method === 'tabs.focus') {
          send({ type: 'reply', id: msg.id, ok: true, result: { ok: true } })
        } else if (msg.method === 'cdp.send') {
          if (params.method === 'Page.getFrameTree') {
            send({
              type: 'reply',
              id: msg.id,
              ok: true,
              result: {
                frameTree: { frame: { id: 'main', url: 'https://spec.example.com/v1' } },
              },
            })
          } else if (params.method === 'Accessibility.getFullAXTree') {
            send({
              type: 'reply',
              id: msg.id,
              ok: true,
              result: {
                nodes: [
                  {
                    nodeId: '1',
                    role: { value: 'RootWebArea' },
                    name: { value: 'Design Spec' },
                    childIds: ['2'],
                  },
                  {
                    nodeId: '2',
                    role: { value: 'heading' },
                    name: { value: 'Live External Spec' },
                    backendDOMNodeId: 11,
                    childIds: [],
                  },
                ],
              },
            })
          } else {
            send({ type: 'reply', id: msg.id, ok: true, result: {} })
          }
        }
      }
    })
    send({ type: 'auth', token })
    send({
      type: 'hello',
      instanceId: 'chrome-main-1',
      profileName: 'Default',
      browserId: 'chrome',
      browserName: 'Google Chrome',
      browserVersion: '145.0',
      extensionVersion: '1.1.0',
      extensionId: DEV_BROWSER_EXTENSION_ID,
    })
    for (let i = 0; i < 80 && !welcome; i++) await delay(20)
    assert.equal(welcome, true)
    assert.ok(connectionChanges >= 1)

    // Both Settings BrowserConnections and ExternalBrowserHost see the connected extension.
    const connStatus = await settingsConnections.handle({
      action: 'browserConnection',
      command: 'status',
    })
    assert.equal(connStatus.profiles.length, 1)
    assert.equal(connStatus.profiles[0].name, 'Default')

    // 3. Bind mock AgentHost and verify LiveDesktopCalls routes host:browser-call & origin-decide.
    const browserResults = new Map()
    const waiters = new Map()
    const originAsked = []
    const originSettled = []
    const boundUpdates = []
    const tabsUpdates = []

    const mockHost = {
      browserResult(callId, result, error) {
        const answer = error ? { error } : { result }
        const list = browserResults.get(callId) ?? []
        list.push(answer)
        browserResults.set(callId, list)
        const w = waiters.get(callId)
        if (w) {
          waiters.delete(callId)
          w(answer)
        }
      },
      openBrowserResult() {},
      settingsResult() {},
      themeResult() {},
      browserWaiting() {},
      browserOriginAsked(requestId, sessionId, origin) {
        originAsked.push({ requestId, sessionId, origin })
      },
      browserOriginSettled(requestId, decision) {
        originSettled.push({ requestId, decision })
      },
      browserHandedBack() {},
      browserAskAnswered() {},
      browserBound(sessionIds) {
        boundUpdates.push([...sessionIds])
      },
      browserTabsChanged(sessionId, tabs) {
        tabsUpdates.push({ sessionId, tabs })
      },
    }

    extHost.bind(mockHost)
    desktopCalls = new LiveDesktopCalls(settings, { browser: extHost })

    const callBrowser = (msg) =>
      new Promise((resolve) => {
        waiters.set(msg.callId, resolve)
        desktopCalls.handle(mockHost, { type: 'host:browser-call', projectPath: root, ...msg })
      })

    const targets = await callBrowser({
      callId: 1,
      sessionId: 'sess-1',
      tool: 'browser_targets',
      args: {},
    })
    assert.ok('result' in targets)
    assert.equal(targets.result.value.targets.length, 1)
    assert.equal(targets.result.value.targets[0].id, 'chrome-main-1')

    // 4. Session-level Share Tab flow via handleSessionCommand.
    const switchSnap = await extHost.handleSessionCommand({
      action: 'sessionBrowser',
      command: 'setEngine',
      sessionId: 'sess-1',
      engine: 'extension',
      instanceId: 'chrome-main-1',
    })
    assert.equal(switchSnap.engine, 'extension')
    assert.equal(switchSnap.connected, true)

    const listed = await extHost.handleSessionCommand({
      action: 'sessionBrowser',
      command: 'listTabs',
      sessionId: 'sess-1',
    })
    assert.equal(listed.tabs.length, 2)

    const shared = await extHost.handleSessionCommand({
      action: 'sessionBrowser',
      command: 'shareTab',
      sessionId: 'sess-1',
      targetId: 'ext:chrome-main-1:7',
      makeActive: true,
    })
    assert.equal(shared.agentTab, 'ext:chrome-main-1:7')
    assert.equal(shared.tabs.length, 1)
    assert.equal(shared.privateTabCount, 1)
    assert.ok(boundUpdates.some((ids) => ids.includes('sess-1')))
    assert.ok(tabsUpdates.some((entry) => entry.sessionId === 'sess-1' && entry.tabs.length === 1))

    // Unshared tab cannot be focused via session command.
    await assert.rejects(
      extHost.handleSessionCommand({
        action: 'sessionBrowser',
        command: 'focusTab',
        sessionId: 'sess-1',
        targetId: 'ext:chrome-main-1:8',
      }),
      { code: 'operation_restricted' },
    )

    // 5. Snapshot on shared tab triggers strict origin check and resolves after host:browser-origin-decide.
    const snapPromise = callBrowser({
      callId: 2,
      sessionId: 'sess-1',
      tool: 'browser_snapshot',
      args: {},
      strictOrigins: true,
    })
    for (let i = 0; i < 60 && originAsked.length === 0; i++) await delay(15)
    assert.equal(originAsked.length, 1)
    assert.equal(originAsked[0].origin, 'https://spec.example.com')

    desktopCalls.handle(mockHost, {
      type: 'host:browser-origin-decide',
      sessionId: 'sess-1',
      requestId: originAsked[0].requestId,
      decision: 'session',
    })
    const snap = await snapPromise
    assert.ok('result' in snap)
    assert.match(snap.result.text, /https:\/\/spec\.example\.com\/v1/)
    assert.match(snap.result.value.snapshot, /Live External Spec/)
    assert.deepEqual(originSettled, [{ requestId: originAsked[0].requestId, decision: 'session' }])

    // 6. Turn ended resets control to idle; revokeTab removes shared tab cleanly.
    desktopCalls.handle(mockHost, { type: 'host:browser-turn-ended', sessionId: 'sess-1' })
    const afterRevoke = await extHost.handleSessionCommand({
      action: 'sessionBrowser',
      command: 'revokeTab',
      sessionId: 'sess-1',
      targetId: 'ext:chrome-main-1:7',
    })
    assert.equal(afterRevoke.tabs.length, 0)
    assert.equal(browserResults.get(1).length, 1)
    assert.equal(browserResults.get(2).length, 1)

    // 7. LiveSessionBrowserService row-scoped GPUI bridge: overview, row mapping (no raw
    // sessionId leaked on the wire), focusSession, draft->persisted transfer, and push events.
    const rowKeys = new Map([[3, 'sess-row-3']])
    const pushed = []
    const rowService = new LiveSessionBrowserService(extHost, {
      rowKey: (rowId) => rowKeys.get(rowId),
      emit: (rowId, data) => pushed.push({ rowId, data }),
    })
    try {
      const overview = await rowService.handle(0, {
        action: 'sessionBrowser',
        command: 'overview',
      })
      assert.equal(overview.command, 'overview')
      assert.equal(overview.profiles.length, 1)
      assert.equal(overview.profiles[0].instanceId, 'chrome-main-1')

      // Focusing a persisted row sets focused session and keeps raw sessionId off wire replies.
      const focused = await rowService.handle(3, {
        action: 'sessionBrowser',
        command: 'focusSession',
        focused: true,
        title: 'Row 3 Chat',
        agentName: 'codex',
        readOnly: false,
      })
      assert.equal(focused.ok, true)
      const focus = rowService.sleepFocus()
      assert.deepEqual(focus, {
        rowId: 3,
        session: 'sess-row-3',
        title: 'Row 3 Chat',
        agentName: 'codex',
        readOnly: false,
      })
      assert.equal(rowService.canSleep(), false)
      await rowService.handle(3, {
        action: 'sessionBrowser',
        command: 'focusSession',
        focused: false,
      })
      rowKeys.set(3, 'different')
      await rowService.restoreFocus(focus)
      assert.equal(rowService.sleepFocus(), undefined)
      rowKeys.set(3, 'sess-row-3')
      await rowService.restoreFocus(focus)
      assert.deepEqual(rowService.sleepFocus(), focus)

      const rowSwitched = await rowService.handle(3, {
        action: 'sessionBrowser',
        command: 'setEngine',
        engine: 'extension',
        instanceId: 'chrome-main-1',
      })
      assert.equal(rowSwitched.rowId, 3)
      assert.equal(rowSwitched.sessionId, 'row:3')
      assert.ok(!JSON.stringify(rowSwitched).includes('sess-row-3'))

      const rowShared = await rowService.handle(3, {
        action: 'sessionBrowser',
        command: 'shareTab',
        targetId: 'ext:chrome-main-1:7',
        makeActive: true,
      })
      assert.equal(rowShared.rowId, 3)
      assert.equal(rowShared.tabs.length, 1)
      assert.ok(pushed.some((item) => item.rowId === 3 && item.data.event === 'sessionBrowser'))

      // Draft row 5 binds to extension, then transfers seamlessly when persisted session arrives.
      await rowService.handle(5, {
        action: 'sessionBrowser',
        command: 'setEngine',
        engine: 'extension',
        instanceId: 'chrome-main-1',
      })
      assert.ok(extHost.tools.external.boundSessionIds().includes('draft:5'))
      rowKeys.set(5, 'sess-persisted-5')
      rowService.receive({
        type: 'session.summary',
        summary: { id: 'sess-persisted-5', archivedAt: null },
      })
      assert.ok(extHost.tools.external.boundSessionIds().includes('sess-persisted-5'))
      assert.ok(!extHost.tools.external.boundSessionIds().includes('draft:5'))

      // Removing a session cleans up its external browser binding.
      rowService.receive({ type: 'session.removed', sessionId: 'sess-persisted-5' })
      assert.ok(!extHost.tools.external.boundSessionIds().includes('sess-persisted-5'))

      // Clean up row 3 shared tab.
      await rowService.handle(3, {
        action: 'sessionBrowser',
        command: 'revokeTab',
        targetId: 'ext:chrome-main-1:7',
      })
    } finally {
      rowService.close()
    }

    // The real host dispatcher drives a row-scoped fake of the private WebView2 pipe.
    const browserFrames = []
    const draftFrames = []
    let formReady = true
    let draftSaved = false
    let nextTreeError
    let heldEvaluation
    const local = new LiveSessionBrowserService(extHost, {
      rowKey(id) {
        if (id === 8 && draftSaved) return 'saved-draft'
        return id === 7 ? 'builtin-test' : undefined
      },
      rowForSession(key) {
        if (key === 'saved-draft' && draftSaved) return 8
        return key === 'builtin-test' ? 7 : undefined
      },
      emit(id, frame) {
        if (frame.event !== 'builtinBrowser') return
        if (id === 8) {
          assert.notEqual(frame.op, 'cdp')
          if (frame.op === 'create') assert.equal(frame.private, true)
          if (frame.op === 'state') assert.equal(frame.control, 'private')
          if (frame.seq) {
            queueMicrotask(() =>
              local.receiveBuiltin(id, {
                generation: frame.generation,
                seq: frame.seq,
                url: frame.url,
              }),
            )
          }
          draftFrames.push(frame)
          return
        }
        assert.equal(id, 7)
        browserFrames.push(frame)
        if (!frame.seq) return
        const reply = { generation: frame.generation, seq: frame.seq }
        if (frame.method === 'Accessibility.getFullAXTree' && nextTreeError) {
          reply.error = nextTreeError
          nextTreeError = undefined
          queueMicrotask(() => local.receiveBuiltin(id, reply))
          return
        }
        if (frame.method === 'Runtime.callFunctionOn' && frame.params.awaitPromise) {
          assert.equal(frame.params.objectId, 'global:1')
          heldEvaluation = (value) =>
            local.receiveBuiltin(id, { ...reply, value: { result: { value } } })
          return
        }
        if (frame.method === 'Input.insertText' && frame.params.text === 'fetch') {
          formReady = false
          const event = (method) =>
            local.receiveBuiltin(id, {
              generation: frame.generation,
              method,
              value: { requestId: 'input-request' },
            })
          event('Network.requestWillBeSent')
          event('Network.loadingFinished')
          setTimeout(() => {
            formReady = true
          }, 160)
        }
        if (frame.op === 'navigate') Object.assign(reply, { url: frame.url, title: 'Fixture' })
        if (frame.op === 'cdp') {
          reply.value =
            frame.method === 'Accessibility.getFullAXTree'
              ? {
                  nodes: [
                    { nodeId: '1', role: { value: 'RootWebArea' }, childIds: ['2'] },
                    {
                      nodeId: '2',
                      role: { value: 'textbox' },
                      name: { value: formReady ? 'Save' : 'Loading' },
                      backendDOMNodeId: 42,
                      childIds: [],
                    },
                  ],
                }
              : frame.method === 'Page.getFrameTree'
                ? { frameTree: { frame: { id: 'root' } } }
                : frame.method === 'DOM.resolveNode'
                  ? { object: { objectId: 'field' } }
                  : frame.method === 'Runtime.evaluate' && frame.params.expression === 'globalThis'
                    ? { result: { objectId: 'global:1' } }
                    : frame.method === 'Runtime.callFunctionOn'
                      ? { result: { value: true } }
                      : {}
        }
        queueMicrotask(() => local.receiveBuiltin(id, reply))
      },
    })
    try {
      const draft = (op, params = {}) =>
        local.handle(8, {
          action: 'sessionBrowser',
          command: 'builtin',
          draft: !draftSaved,
          generation: 0,
          op,
          ...params,
        })
      await assert.rejects(draft('new', { draft: false }), { code: 'operation_restricted' })
      await assert.rejects(draft(['new']), { code: 'operation_restricted' })
      await draft('new')
      const empty = draftFrames.at(-1)
      assert.equal(empty.op, 'blank')
      assert.equal(empty.private, true)
      await draft('close', { generation: empty.generation })
      assert.deepEqual(
        draftFrames.map((frame) => frame.op),
        ['blank', 'close'],
      )
      await draft('navigate', { url: 'localhost:5173/private' })
      const privatePage = draftFrames.find((frame) => frame.op === 'create').generation
      assert.equal(extHost.tools.builtin.available('draft:8'), false)
      await assert.rejects(draft('share', { generation: privatePage }), {
        code: 'operation_restricted',
      })
      draftSaved = true
      local.receive({ type: 'session.summary', summary: { id: 'saved-draft', archivedAt: null } })
      await draft('navigate', { generation: privatePage, url: 'localhost:5173/after' })
      assert.equal(draftFrames.filter((frame) => frame.op === 'create').length, 1)
      await draft('close', { generation: privatePage })
      assert.equal(draftFrames.at(-1).op, 'close')

      let next = 20
      const invoke = (tool, args = {}, extra = {}) =>
        callBrowser({ callId: next++, sessionId: 'builtin-test', tool, args, ...extra })
      const user = (op, params = {}) =>
        local.handle(7, {
          action: 'sessionBrowser',
          command: 'builtin',
          op,
          generation: 0,
          ...params,
        })
      const url = 'http://localhost:5173/'
      assert.equal(
        (await invoke('browser_select_target', { target: 'builtin' })).result.value.currentTarget
          .online,
        true,
      )
      assert.equal(
        (await invoke('browser_navigate', { url }, { isolated: true })).error.code,
        'not_allowed',
      )
      assert.equal(
        (await invoke('browser_navigate', { url: 'file:///C:/example' })).error.code,
        'not_allowed',
      )
      assert.equal(
        (await invoke('browser_navigate', { url }, { sessionId: 'missing' })).error.code,
        'unavailable',
      )
      const blocked = invoke(
        'browser_navigate',
        { url: 'https://other.example.com/' },
        { strictOrigins: true },
      )
      for (let i = 0; i < 80 && originAsked.length < 2; i++) await delay(10)
      assert.equal(originAsked[1]?.origin, 'https://other.example.com')
      desktopCalls.handle(mockHost, { type: 'host:browser-turn-ended', sessionId: 'builtin-test' })
      assert.equal((await blocked).error.code, 'not_allowed')
      desktopCalls.handle(mockHost, {
        type: 'host:browser-origin-decide',
        sessionId: 'builtin-test',
        requestId: originAsked[1].requestId,
        decision: 'session',
      })
      assert.equal(browserFrames.length, 0)
      const opened = await invoke('browser_navigate', { url })
      assert.match(opened.result.value.snapshot, /Save/)
      assert.ok(browserFrames.some((f) => f.op === 'create' && f.reveal))
      assert.deepEqual((await invoke('browser_tabs', { action: 'list' })).result.value.tabs, [
        {
          index: 0,
          url,
          title: 'Fixture',
          current: true,
          released: false,
          yours: true,
          usable: true,
        },
      ])
      const samples = []
      for (let i = 0; i < 5; i++) {
        const start = performance.now()
        const typed = await invoke('browser_type', { ref: 'e1', text: 'test' + i })
        assert.equal(typed.error, undefined)
        assert.match(typed.result.value.snapshot, /Save/)
        samples.push(Math.round(performance.now() - start))
      }
      console.log('Built-in input incl. AX snapshot (ms)', samples)
      const checks = () =>
        browserFrames.filter(
          (frame) => frame.method === 'Runtime.callFunctionOn' && frame.params.arguments,
        ).length
      assert.equal(checks(), 5)
      const pendingEdit = await invoke('browser_type', { ref: 'e1', text: 'fetch' })
      assert.match(pendingEdit.result.value.snapshot, /Save/)
      assert.equal(checks(), 5, 'A request during input must use the full wait')
      const generation = browserFrames.find((f) => f.op === 'create').generation
      local.receiveBuiltin(9, { generation, url: 'https://wrong.test/' })
      local.receiveBuiltin(7, { generation: generation + 1, url: 'https://stale.test/' })
      assert.equal((await invoke('browser_snapshot')).result.value.url, url)
      for (const code of ['invalid', 'timeout', 'stale_ref', 'not_allowed', 'unavailable']) {
        nextTreeError = code
        assert.equal((await invoke('browser_snapshot')).error.code, code)
      }
      nextTreeError = 'invalid_result'
      assert.equal((await invoke('browser_snapshot')).error.code, 'invalid')
      assert.match((await invoke('browser_snapshot')).result.value.snapshot, /Save/)
      const event = (method, value) => local.receiveBuiltin(7, { generation, method, value })
      event('Runtime.consoleAPICalled', { type: 'warning', args: [{ value: 'Fixture warning' }] })
      event('Network.requestWillBeSent', {
        requestId: 'observed',
        request: { method: 'POST', url: url + 'save' },
      })
      event('Network.loadingFinished', { requestId: 'observed' })
      const requests = (await invoke('browser_network_requests')).result.value.requests
      assert.deepEqual(requests.at(-1), {
        method: 'POST',
        url: url + 'save',
        type: '',
        status: null,
        size: null,
      })
      event('Network.requestWillBeSent', {
        requestId: 'download',
        type: 'Image',
        request: { method: 'GET', url: url + 'preview.png' },
      })
      event('Network.responseReceived', { requestId: 'download', response: { status: 200 } })
      event('Network.loadingFinished', { requestId: 'download', encodedDataLength: 357 })
      const downloads = (await invoke('browser_network_requests')).result.value.requests
      assert.deepEqual(downloads.at(-1), {
        method: 'GET',
        url: url + 'preview.png',
        type: 'Image',
        status: 200,
        size: 357,
      })
      const messages = (await invoke('browser_console_messages')).result.value.messages
      assert.equal(messages.at(-1).text, 'Fixture warning')
      assert.equal(messages.at(-1).level, 'warn')
      const tabs = async (action, index) => {
        const response = await invoke('browser_tabs', {
          action,
          ...(index === undefined ? {} : { index }),
        })
        assert.equal(response.error, undefined)
        return response.result.value.tabs
      }
      await user('new')
      const hidden = browserFrames.at(-1).generation
      assert.equal(browserFrames.at(-1).op, 'blank')
      await assert.rejects(user('navigate', { generation: hidden, url: 'file:///C:/example' }))
      assert.ok(!browserFrames.some((f) => f.generation === hidden && f.op === 'create'))
      await user('navigate', { generation: hidden, url: 'localhost:5173/private' })
      assert.equal(
        browserFrames.filter((f) => f.generation === hidden && f.op === 'create').length,
        1,
      )
      assert.deepEqual(
        (await tabs('list')).map((t) => t.url),
        [url],
      )
      assert.equal((await invoke('browser_snapshot')).result.value.url, url)
      const pair = await tabs('new')
      assert.deepEqual(
        pair.map((t) => t.current),
        [false, true],
      )
      assert.equal(pair[1].url, 'about:blank')
      const other = browserFrames.findLast((frame) => frame.op === 'create').generation
      assert.equal(
        (await invoke('browser_navigate', { url: url + 'two' })).result.value.url,
        url + 'two',
      )
      assert.deepEqual(
        (await tabs('select', 0)).map((t) => t.current),
        [true, false],
      )
      const stale = await invoke('browser_type', { ref: 'e1', text: 'wrong tab' })
      assert.equal(stale.error.code, 'stale_ref')
      assert.equal((await invoke('browser_snapshot')).result.value.url, url)
      assert.equal((await tabs('close', 1)).length, 1)
      assert.ok(browserFrames.some((f) => f.op === 'close' && f.generation === other))
      await assert.rejects(user('close', { generation: other }))
      assert.equal(
        (await invoke('browser_tabs', { action: 'select', index: 1 })).error.code,
        'unavailable',
      )
      await tabs('new')
      const extra = browserFrames.findLast((frame) => frame.op === 'create').generation
      await tabs('select', 0)
      await user('private', { generation: extra })
      assert.equal((await tabs('list')).length, 1)
      assert.equal((await invoke('browser_snapshot')).result.value.url, url)
      await user('close', { generation: extra })
      await user('close', { generation: hidden })
      const evaluating = invoke('browser_evaluate', { function: 'async () => document.title' })
      for (let i = 0; i < 100 && !heldEvaluation; i++) await delay(10)
      assert.ok(heldEvaluation)
      await user('takeOver', { generation })
      assert.equal((await evaluating).error.code, 'no_page')
      heldEvaluation('stale value')
      event('Runtime.consoleAPICalled', { type: 'log', args: [{ value: 'Private message' }] })
      await user('new')
      const unopened = browserFrames.at(-1).generation
      await assert.rejects(user('share', { generation: unopened }), { code: 'not_allowed' })
      assert.ok(!browserFrames.some((f) => f.generation === unopened && f.op === 'create'))
      await user('close', { generation: unopened })
      const paused = browserFrames.length
      assert.equal((await invoke('browser_snapshot')).error.code, 'user_has_control')
      assert.equal(browserFrames.length, paused)
      await user('handBack', { generation })
      assert.match((await invoke('browser_snapshot')).result.value.snapshot, /Save/)
      assert.deepEqual((await invoke('browser_console_messages')).result.value.messages, [])
      const asking = invoke('browser_ask_user', { reason: 'Confirm the form', step: 'other' })
      for (let i = 0; i < 100 && !browserFrames.some((f) => f.control === 'asks'); i++)
        await delay(10)
      assert.ok(browserFrames.some((f) => f.control === 'asks'))
      await user('done', { generation })
      assert.equal((await asking).result.value.outcome, 'done')
      desktopCalls.handle(mockHost, { type: 'host:browser-turn-ended', sessionId: 'builtin-test' })
      assert.deepEqual((await invoke('browser_tabs', { action: 'close' })).result.value.tabs, [])
      await user('new')
      const blank = browserFrames.at(-1).generation
      await user('share', { generation: blank })
      assert.equal(
        browserFrames.filter((f) => f.generation === blank && f.op === 'create').length,
        1,
      )
      assert.equal((await tabs('list'))[0].url, 'about:blank')
      await user('close', { generation: blank })
      await user('navigate', { url: 'localhost:5173' })
      assert.equal((await invoke('browser_snapshot')).error.code, 'not_allowed')
      const personal = browserFrames.findLast((frame) => frame.op === 'create').generation
      await user('share', { generation: personal })
      assert.match((await invoke('browser_snapshot')).result.value.snapshot, /Save/)
      assert.equal((await invoke('browser_tabs', { action: 'close' })).error.code, 'unavailable')
      local.receive({ type: 'session.removed', sessionId: 'builtin-test' })
      assert.equal((await invoke('browser_snapshot')).error.code, 'no_page')
    } finally {
      local.close()
    }

    console.log('live-browser-external checks passed')
  } finally {
    mockExtSocket?.destroy()
    await settingsConnections?.close()
    await desktopCalls?.close()
    if (extHost) {
      unregisterExternalBrowserHost(profile, extHost)
      await extHost.close()
    }
    await rm(root, { recursive: true, force: true })
  }
}

await run()
