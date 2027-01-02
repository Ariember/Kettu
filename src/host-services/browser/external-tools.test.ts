import { once } from 'node:events'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createConnection, type Socket } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { WebSocketServer, type WebSocket } from 'ws'
import { DEV_BROWSER_EXTENSION_ID } from '@shared/browser-host'
import { DEFAULT_SETTINGS, type SettingsFile } from '@shared/settings'
import { NativeFrameDecoder, packNativeFrame } from './extension-framing'
import { ExternalBrowserTools } from './external-tools'
import { connectDescriptorPath, type NativeHostEnv } from './native-messaging'
import { BrowserOrigins, BrowserOriginStore } from './origins'

interface MockPage {
  targetId: string
  url: string
  title: string
  axName: string
  uploadedFiles: string[]
}

async function startMockCdpServer(initialPages: MockPage[]) {
  const pages = new Map<string, MockPage>(initialPages.map((p) => [p.targetId, { ...p }]))
  const attached = new Map<string, string>() // sessionId -> targetId
  const detachedTargets: string[] = []
  const closedTargets: string[] = []
  const sockets = new Set<WebSocket>()
  let nextTargetNum = 10
  let nextSessionNum = 1

  const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 })
  await once(wss, 'listening')
  const addr = wss.address()
  if (!addr || typeof addr === 'string') throw new Error('Expected numeric WebSocket port')
  const wsUrl = `ws://127.0.0.1:${addr.port}/devtools/browser/mock-cdp`

  wss.on('connection', (ws) => {
    sockets.add(ws)
    ws.on('close', () => sockets.delete(ws))
    ws.on('message', (raw) => {
      const msg = JSON.parse(raw.toString('utf8')) as {
        id: number
        method: string
        params?: Record<string, unknown>
        sessionId?: string
      }
      const reply = (result: unknown) => {
        const body: Record<string, unknown> = { id: msg.id, result }
        if (msg.sessionId) body.sessionId = msg.sessionId
        ws.send(JSON.stringify(body))
      }
      const emit = (method: string, params: Record<string, unknown>, sessionId?: string) => {
        const body: Record<string, unknown> = { method, params }
        if (sessionId) body.sessionId = sessionId
        ws.send(JSON.stringify(body))
      }

      if (!msg.sessionId) {
        switch (msg.method) {
          case 'Browser.getVersion':
            reply({
              product: 'Chrome/145.0.0.0',
              protocolVersion: '1.3',
              userAgent: 'Mozilla/5.0 MockChrome/145',
            })
            return
          case 'Target.setDiscoverTargets':
            reply({})
            return
          case 'Target.getTargets':
            reply({
              targetInfos: [...pages.values()].map((p) => ({
                targetId: p.targetId,
                type: 'page',
                title: p.title,
                url: p.url,
              })),
            })
            return
          case 'Target.createTarget': {
            const targetId = `page-${++nextTargetNum}`
            const url = typeof msg.params?.url === 'string' ? msg.params.url : 'about:blank'
            const page: MockPage = {
              targetId,
              url,
              title: url === 'about:blank' ? '' : 'New Page',
              axName: 'Blank Page',
              uploadedFiles: [],
            }
            pages.set(targetId, page)
            reply({ targetId })
            return
          }
          case 'Target.attachToTarget': {
            const targetId = String(msg.params?.targetId ?? '')
            const sessionId = `cdp-sess-${nextSessionNum++}`
            attached.set(sessionId, targetId)
            reply({ sessionId })
            return
          }
          case 'Target.detachFromTarget': {
            const sessionId = String(msg.params?.sessionId ?? '')
            const targetId = attached.get(sessionId)
            if (targetId) detachedTargets.push(targetId)
            attached.delete(sessionId)
            reply({})
            return
          }
          case 'Target.activateTarget':
            reply({})
            return
          case 'Target.closeTarget': {
            const targetId = String(msg.params?.targetId ?? '')
            closedTargets.push(targetId)
            pages.delete(targetId)
            reply({ success: true })
            return
          }
          default:
            reply({})
            return
        }
      }

      const targetId = attached.get(msg.sessionId)
      const page = targetId ? pages.get(targetId) : undefined
      switch (msg.method) {
        case 'Page.getFrameTree':
          reply({
            frameTree: {
              frame: { id: 'main-frame', url: page?.url ?? 'about:blank' },
            },
          })
          return
        case 'Page.createIsolatedWorld':
          reply({ executionContextId: 77 })
          return
        case 'Page.navigate': {
          const url = String(msg.params?.url ?? 'about:blank')
          if (page) {
            page.url = url
            page.title = `Title for ${new URL(url).hostname}`
            page.axName = `Mock heading at ${url}`
          }
          reply({ frameId: 'main-frame' })
          setTimeout(() => {
            emit('Page.frameNavigated', { frame: { id: 'main-frame', url } }, msg.sessionId)
            emit('Page.loadEventFired', { timestamp: Date.now() / 1000 }, msg.sessionId)
            emit(
              'Target.targetInfoChanged',
              {
                targetInfo: {
                  targetId,
                  type: 'page',
                  title: page?.title ?? '',
                  url,
                },
              },
              undefined,
            )
          }, 5)
          return
        }
        case 'Accessibility.getFullAXTree':
          reply({
            nodes: [
              {
                nodeId: '1',
                role: { value: 'RootWebArea' },
                name: { value: page?.title ?? 'Page' },
                childIds: ['2'],
              },
              {
                nodeId: '2',
                role: { value: 'heading' },
                name: { value: page?.axName ?? 'Heading' },
                backendDOMNodeId: 101,
                childIds: [],
              },
            ],
          })
          return
        case 'Runtime.evaluate': {
          const expr = String(msg.params?.expression ?? '')
          if (expr.includes('document.title')) {
            reply({ result: { type: 'string', value: page?.title ?? '' } })
            return
          }
          if (msg.params?.returnByValue === false && expr.includes('querySelector')) {
            reply({
              result: {
                type: 'object',
                subtype: 'node',
                objectId: 'file-input-obj-1',
              },
            })
            return
          }
          reply({ result: { type: 'object', value: { ok: true } } })
          return
        }
        case 'Runtime.callFunctionOn': {
          const fn = String(msg.params?.functionDeclaration ?? '')
          if (fn.includes("type !== 'file'")) {
            reply({
              result: {
                type: 'object',
                value: {
                  ok: true,
                  multiple: true,
                  disabled: false,
                  tag: 'input',
                  type: 'file',
                },
              },
            })
            return
          }
          reply({ result: { type: 'object', value: { ok: true } } })
          return
        }
        case 'DOM.getDocument':
          reply({ root: { nodeId: 1 } })
          return
        case 'DOM.querySelector':
          reply({ nodeId: 42 })
          return
        case 'DOM.describeNode':
          reply({
            node: {
              nodeId: 42,
              backendNodeId: 42,
              nodeName: 'INPUT',
              attributes: ['type', 'file', 'multiple', ''],
            },
          })
          return
        case 'DOM.setFileInputFiles': {
          const files = Array.isArray(msg.params?.files) ? msg.params.files.map(String) : []
          if (page) page.uploadedFiles = files
          reply({})
          return
        }
        default:
          reply({})
      }
    })
  })

  return {
    port: addr.port,
    wsUrl,
    pages,
    detachedTargets,
    closedTargets,
    async close() {
      for (const s of sockets) s.terminate()
      await new Promise<void>((resolve) => wss.close(() => resolve()))
    },
  }
}

interface MockExtensionTab {
  tabId: number
  windowId: number
  title: string
  url: string
  active: boolean
  groupId: number
  inKettuGroup: boolean
}

async function connectMockExtension(
  descriptorFile: string,
  info: {
    instanceId: string
    profileName: string
    browserId: string
    browserName: string
    tabs: MockExtensionTab[]
  },
) {
  const descriptor = await readFile(descriptorFile, 'utf8')
  const port = Number(descriptor.match(/port=(\d+)/)?.[1])
  const token = descriptor.split('token=')[1]?.trim() ?? ''
  const socket: Socket = createConnection({ host: '127.0.0.1', port })
  await once(socket, 'connect')

  const decoder = new NativeFrameDecoder()
  const attachedTabs = new Set<number>()
  const detachedTabs: number[] = []
  const overlayUpdates: { tabId: number; kind: string }[] = []
  const tabs = new Map<number, MockExtensionTab>(info.tabs.map((t) => [t.tabId, { ...t }]))

  let welcomeResolve!: () => void
  const welcomeReady = new Promise<void>((resolve) => {
    welcomeResolve = resolve
  })

  const send = (msg: object) => {
    socket.write(packNativeFrame(msg))
  }

  socket.on('data', (chunk) => {
    for (const raw of decoder.push(chunk)) {
      if (!raw || typeof raw !== 'object') continue
      const msg = raw as Record<string, unknown>
      if (msg.type === 'welcome') {
        welcomeResolve()
        continue
      }
      if (msg.type === 'ping') {
        send({ type: 'pong', ts: msg.ts })
        continue
      }
      if (msg.type !== 'req' || typeof msg.id !== 'number') continue
      const params = (msg.params ?? {}) as Record<string, unknown>
      const ok = (result: unknown) => send({ type: 'reply', id: msg.id, ok: true, result })
      switch (msg.method) {
        case 'tabs.list':
          ok({ tabs: [...tabs.values()] })
          break
        case 'cdp.attach': {
          const tabId = Number(params.tabId)
          attachedTabs.add(tabId)
          ok({ attached: true })
          break
        }
        case 'cdp.detach': {
          const tabId = Number(params.tabId)
          attachedTabs.delete(tabId)
          detachedTabs.push(tabId)
          ok({ detached: true })
          break
        }
        case 'overlay.update': {
          overlayUpdates.push({
            tabId: Number(params.tabId),
            kind: String(params.kind ?? 'idle'),
          })
          ok({ ok: true })
          break
        }
        case 'overlay.setInjecting':
          ok({ ok: true })
          break
        case 'cdp.send': {
          const tabId = Number(params.tabId)
          const tab = tabs.get(tabId)
          const method = String(params.method ?? '')
          if (method === 'Page.getFrameTree') {
            ok({ frameTree: { frame: { id: 'main', url: tab?.url ?? 'about:blank' } } })
          } else if (method === 'Accessibility.getFullAXTree') {
            ok({
              nodes: [
                {
                  nodeId: '1',
                  role: { value: 'RootWebArea' },
                  name: { value: tab?.title ?? 'Shared Page' },
                  childIds: ['2'],
                },
                {
                  nodeId: '2',
                  role: { value: 'heading' },
                  name: { value: `Extension Heading: ${tab?.title ?? ''}` },
                  backendDOMNodeId: 201,
                  childIds: [],
                },
              ],
            })
          } else {
            ok({})
          }
          break
        }
        default:
          ok({})
      }
    }
  })

  send({ type: 'auth', token })
  send({
    type: 'hello',
    instanceId: info.instanceId,
    profileName: info.profileName,
    browserId: info.browserId,
    browserName: info.browserName,
    browserVersion: '145.0.0.0',
    extensionVersion: '1.1.0',
    extensionId: DEV_BROWSER_EXTENSION_ID,
  })
  await welcomeReady

  return {
    attachedTabs,
    detachedTabs,
    overlayUpdates,
    sendUserAction(action: string, data: Record<string, unknown>) {
      send({ type: 'userAction', action, ...data })
    },
    close() {
      socket.destroy()
    },
  }
}

describe('ExternalBrowserTools (mocked CDP & mocked Extension)', () => {
  it('retires WebView2 generations across bridge replacement and rejects unapproved location commits', async () => {
    const root = await mkdtemp(join(tmpdir(), 'kettu-builtin-'))
    const origins = new BrowserOrigins(await BrowserOriginStore.load(root), {
      asked: () => {},
      settled: () => {},
      changed: () => {},
      strictPermissions: () => true,
    })
    const tools = new ExternalBrowserTools({
      env: {
        platform: 'linux',
        home: root,
        localAppData: null,
        configHome: null,
        programFiles: [],
      },
      origins,
      settings: () => structuredClone(DEFAULT_SETTINGS),
      log: () => {},
    })
    const frames: Record<string, unknown>[] = []
    const attach = async () => {
      tools.attachBuiltin({
        rowForSession: (session) => (session === 'local' ? 7 : undefined),
        emit(row, data) {
          const frame = data as Record<string, unknown>
          frames.push(frame)
          if (frame.seq) {
            queueMicrotask(() => {
              tools.builtin?.receive(row, {
                generation: frame.generation,
                seq: frame.seq,
                url: frame.url,
              })
            })
          }
        },
      })
      await tools.builtin!.user('local', {
        op: 'navigate',
        generation: 0,
        url: 'http://localhost:5173/private',
      })
      return frames.findLast((frame) => frame.op === 'create')!.generation
    }
    try {
      const old = await attach()
      const current = await attach()
      expect(current).not.toBe(old)
      expect(frames.filter((frame) => frame.op === 'close')).toEqual([
        expect.objectContaining({ generation: old }),
      ])
      const count = frames.length
      tools.builtin!.receive(7, { generation: old, seq: 0, error: 'unavailable' })
      tools.builtin!.receive(7, { generation: String(current), seq: 0, error: 'unavailable' })
      tools.builtin!.receive(7, { generation: current, seq: 2, url: 'http://localhost:5173/stale' })
      tools.builtin!.receive(8, { generation: current, url: 'https://unexpected.test/' })
      expect(frames).toHaveLength(count)
      tools.builtin!.receive(7, { generation: current, loading: true })
      expect(frames.at(-1)).toMatchObject({ op: 'state', control: 'private', loading: true })
      tools.builtin!.receive(7, {
        generation: current,
        url: 'http://localhost:5173/next',
        title: 'Next',
      })
      expect(frames.at(-1)).toMatchObject({ loading: true, title: 'Next' })
      tools.builtin!.receive(7, { generation: current, loading: false })
      expect(frames.at(-1)).toMatchObject({
        op: 'state',
        control: 'private',
        url: 'http://localhost:5173/next',
        title: 'Next',
        loading: false,
      })
      tools.builtin!.receive(7, {
        generation: current,
        seq: 0,
        url: 'about:blank',
        error: 'navigation_failed',
      })
      expect(frames.at(-1)).toMatchObject({
        op: 'state',
        control: 'private',
        url: 'http://localhost:5173/next',
        error: true,
      })
      tools.builtin!.receive(7, { generation: current, url: 'https://unexpected.test/' })
      expect(frames.at(-1)).toMatchObject({ op: 'close', generation: current, error: true })
      const blankBeforeNav = frames.length
      await tools.builtin!.user('local', { op: 'new', generation: 0 })
      const blankGen = frames.at(-1)!.generation
      await tools.builtin!.user('local', { op: 'share', generation: blankGen })
      const afterCreate = frames.length
      tools.builtin!.receive(7, { generation: blankGen, seq: 0, url: 'about:blank', title: '' })
      expect(frames.slice(blankBeforeNav).some((frame) => frame.op === 'close')).toBe(false)
      expect(frames).toHaveLength(afterCreate)

      const link = { op: 'navigate', generation: 0, url: 'https://example.test/guide' }
      await expect(tools.builtin!.user('local', link)).rejects.toMatchObject({
        code: 'unavailable',
      })
      await tools.builtin!.user('local', { ...link, newTab: true })
      const linkFrames = frames.slice(afterCreate)
      const created = linkFrames[0]
      expect(created).toMatchObject({ op: 'create', private: true, reveal: true })
      expect(created.generation).not.toBe(blankGen)
      expect(linkFrames.every((frame) => frame.generation === created.generation)).toBe(true)
      expect(linkFrames.at(-1)).toMatchObject({
        op: 'state',
        control: 'private',
        url: link.url,
      })

      const withCredentials = await attach()
      tools.builtin!.receive(7, {
        generation: withCredentials,
        url: 'http://user@localhost:5173/private',
      })
      expect(frames.at(-1)).toMatchObject({ op: 'close', generation: withCredentials, error: true })
      expect(frames.some((frame) => frame.op === 'cdp')).toBe(false)
    } finally {
      await tools.shutdown()
      await rm(root, { recursive: true, force: true })
    }
  })

  it('runs AutoConnect target approval, origin approval, snapshot, shareTab/revokeTab, upload approval, and Bot isolation', async () => {
    const root = await mkdtemp(join(tmpdir(), 'kettu-ext-tools-cdp-'))
    const cdp = await startMockCdpServer([
      {
        targetId: 'user-private-1',
        url: 'https://private.local.test/inbox',
        title: 'Private Inbox',
        axName: 'Private Inbox',
        uploadedFiles: [],
      },
      {
        targetId: 'user-shared-2',
        url: 'https://shared.local.test/dashboard',
        title: 'Shared Dashboard',
        axName: 'Shared Dashboard Heading',
        uploadedFiles: [],
      },
    ])
    const settings: SettingsFile = structuredClone(DEFAULT_SETTINGS)
    const askedOrigins: { id: number; sessionId: string; origin: string }[] = []
    const settledOrigins: { id: number; decision: string }[] = []
    const waitingEvents: { callId: number; waiting: boolean }[] = []

    const store = await BrowserOriginStore.load(root)
    const origins = new BrowserOrigins(store, {
      asked: (req) => askedOrigins.push(req),
      settled: ({ id, decision }) => settledOrigins.push({ id, decision }),
      changed: () => {},
      strictPermissions: () => true,
      waitMs: 5_000,
    })

    const tools = new ExternalBrowserTools({
      env: {
        platform: 'linux',
        home: root,
        localAppData: null,
        configHome: null,
        programFiles: [],
      },
      origins,
      settings: () => settings,
      waiting: (callId, waiting) => waitingEvents.push({ callId, waiting }),
      log: () => {},
      discoverPort: async () => ({
        browserId: 'chrome',
        browserName: 'Google Chrome',
        port: cdp.port,
        wsPath: '/devtools/browser/mock-cdp',
        wsUrl: cdp.wsUrl,
        portPath: join(root, 'DevToolsActivePort'),
      }),
      extensionServerOptions: {
        env: {
          platform: 'linux',
          home: root,
          localAppData: null,
          xdgDataHome: null,
          xdgConfigHome: null,
        },
        transport: 'tcp',
      },
    })

    try {
      // 1. browser_targets shows AutoConnect with builtinOnline: false.
      const targetsAns = await tools.call(1, 'sess-1', 'browser_targets', {})
      expect('result' in targetsAns).toBe(true)
      if (!('result' in targetsAns)) throw new Error('expected result')
      const targetsVal = targetsAns.result.value as {
        currentTarget: { online: boolean; engine: string }
        targets: { id: string; mode: string }[]
      }
      expect(targetsVal.currentTarget.engine).toBe('builtin')
      expect(targetsVal.currentTarget.online).toBe(false)
      expect(targetsVal.targets.some((t) => t.id === 'autoconnect')).toBe(true)

      // 2. A host without a local WebView2 bridge cannot select the built-in target.
      const builtinAns = await tools.call(2, 'sess-1', 'browser_select_target', {
        target: 'builtin',
      })
      expect('error' in builtinAns && builtinAns.error.code).toBe('unavailable')

      // 3. Isolated Bot work session cannot switch to or drive external desktop browsers.
      const botAns = await tools.call(
        3,
        'bot-work-1',
        'browser_select_target',
        { target: 'autoconnect' },
        '',
        { isolated: true },
      )
      expect('error' in botAns && botAns.error.code).toBe('not_allowed')

      // 4. Selecting AutoConnect requires single upstream target confirmation.
      const needAllow = await tools.call(4, 'sess-1', 'browser_select_target', {
        target: 'autoconnect',
      })
      expect('error' in needAllow && needAllow.error.code).toBe('needs_allow')
      expect('error' in needAllow && needAllow.error.target?.id).toBe('autoconnect')

      const selected = await tools.call(
        5,
        'sess-1',
        'browser_select_target',
        { target: 'autoconnect' },
        '',
        { allowTarget: 'autoconnect' },
      )
      expect('result' in selected).toBe(true)

      // 5. Navigating to an external origin asks once via BrowserOrigins and extends wait timeout.
      const navPromise = tools.call(
        6,
        'sess-1',
        'browser_navigate',
        { url: 'https://docs.example.com/guide' },
        root,
        { strictOrigins: true },
      )
      while (askedOrigins.length === 0) {
        await new Promise((r) => setTimeout(r, 10))
      }
      expect(askedOrigins[0]).toEqual({
        id: 1,
        sessionId: 'sess-1',
        origin: 'https://docs.example.com',
      })
      expect(waitingEvents.some((e) => e.callId === 6 && e.waiting === true)).toBe(true)
      tools.decideOrigin('sess-1', askedOrigins[0]!.id, 'session')
      const navRes = await navPromise
      expect('result' in navRes).toBe(true)
      expect(settledOrigins).toContainEqual({ id: 1, decision: 'session' })

      // 6. Snapshot reads the mocked accessibility tree; private user tab is never exposed.
      const snap = await tools.call(7, 'sess-1', 'browser_snapshot', {}, root)
      expect('result' in snap).toBe(true)
      if ('result' in snap) {
        expect(snap.result.text).toContain('https://docs.example.com/guide')
        expect((snap.result.value as { snapshot: string }).snapshot).toContain(
          'Mock heading at https://docs.example.com/guide',
        )
      }
      const tabsList = await tools.call(8, 'sess-1', 'browser_tabs', { action: 'list' }, root)
      expect('result' in tabsList).toBe(true)
      if ('result' in tabsList) {
        expect(tabsList.result.text).not.toContain('Private Inbox')
        expect(tabsList.result.text).not.toContain('Shared Dashboard')
      }

      // 7. User lists Chrome tabs and explicitly shares one into the session, then revokes it.
      const choices = await tools.listUserChromeTabs('sess-1')
      expect(choices.some((c) => c.targetId === 'user-shared-2')).toBe(true)
      const afterShare = await tools.shareTab('sess-1', 'user-shared-2', { makeActive: true })
      expect(afterShare.agentTab).toBe('user-shared-2')
      const sharedSnap = await tools.call(9, 'sess-1', 'browser_snapshot', {}, root)
      expect('result' in sharedSnap).toBe(true)
      if ('result' in sharedSnap) {
        expect((sharedSnap.result.value as { snapshot: string }).snapshot).toContain(
          'Shared Dashboard Heading',
        )
      }
      await tools.revokeTab('sess-1', 'user-shared-2')
      expect(cdp.detachedTargets).toContain('user-shared-2')
      expect(cdp.closedTargets).not.toContain('user-shared-2')

      // 8. Upload file in AutoConnect requires single-use approval token and rejects replay.
      const sampleFile = join(root, 'report.txt')
      await writeFile(sampleFile, 'hello browser upload', 'utf8')
      const needUpload = await tools.call(
        10,
        'sess-1',
        'browser_upload_file',
        { selector: 'input[type="file"]', paths: [sampleFile] },
        root,
      )
      expect('error' in needUpload && needUpload.error.code).toBe('needs_allow')
      const uploadId = 'error' in needUpload ? needUpload.error.upload?.id : undefined
      expect(typeof uploadId).toBe('string')

      const uploaded = await tools.call(
        11,
        'sess-1',
        'browser_upload_file',
        { selector: 'input[type="file"]', paths: [sampleFile] },
        root,
        { allowUpload: uploadId },
      )
      expect('result' in uploaded).toBe(true)
      const activePage = cdp.pages.get(tools.external.agentTab('sess-1')!)
      expect(activePage?.uploadedFiles.length).toBe(1)

      const replayed = await tools.call(
        12,
        'sess-1',
        'browser_upload_file',
        { selector: 'input[type="file"]', paths: [sampleFile] },
        root,
        { allowUpload: uploadId },
      )
      expect('error' in replayed && replayed.error.code).toBe('not_allowed')
    } finally {
      await tools.shutdown()
      await cdp.close()
      await rm(root, { recursive: true, force: true })
    }
  })

  it('connects Chrome/Edge extensions, claims popup-shared tabs, enforces extension upload refusal, and syncs takeover/handback', async () => {
    const root = await mkdtemp(join(tmpdir(), 'kettu-ext-tools-nm-'))
    const env: NativeHostEnv = {
      platform: 'linux',
      home: root,
      localAppData: null,
      xdgDataHome: null,
      xdgConfigHome: null,
    }
    const settings: SettingsFile = structuredClone(DEFAULT_SETTINGS)
    const handedBackCalls: { sessionId: string; ms: number }[] = []
    const store = await BrowserOriginStore.load(root)
    const origins = new BrowserOrigins(store, {
      asked: () => {},
      settled: () => {},
      changed: () => {},
      strictPermissions: () => false,
    })

    const tools = new ExternalBrowserTools({
      env: {
        platform: 'linux',
        home: root,
        localAppData: null,
        configHome: null,
        programFiles: [],
      },
      origins,
      settings: () => settings,
      handedBack: (sessionId, ms) => handedBackCalls.push({ sessionId, ms }),
      log: () => {},
      discoverPort: async () => null,
      extensionServerOptions: { env, transport: 'tcp' },
    })

    await tools.external.getExtensionServer().start()
    const descriptorFile = connectDescriptorPath(env)
    const chromeExt = await connectMockExtension(descriptorFile, {
      instanceId: 'chrome-work-1',
      profileName: 'Work',
      browserId: 'chrome',
      browserName: 'Google Chrome',
      tabs: [
        {
          tabId: 42,
          windowId: 1,
          title: 'Local App',
          url: 'http://127.0.0.1:3000/app',
          active: true,
          groupId: -1,
          inKettuGroup: false,
        },
      ],
    })
    const edgeExt = await connectMockExtension(descriptorFile, {
      instanceId: 'edge-personal-2',
      profileName: 'Personal',
      browserId: 'edge',
      browserName: 'Microsoft Edge',
      tabs: [],
    })

    try {
      // 1. browser_targets lists both connected Chrome and Edge profiles.
      const targetsAns = await tools.call(1, 'sess-ext', 'browser_targets', {})
      expect('result' in targetsAns).toBe(true)
      if (!('result' in targetsAns)) throw new Error('expected result')
      const val = targetsAns.result.value as { targets: { id: string; browserId: string }[] }
      expect(val.targets.map((t) => t.id).sort()).toEqual(['chrome-work-1', 'edge-personal-2'])

      // 2. Extension popup shares tab 42 while no GPUI session is focused -> staged as pending.
      chromeExt.sendUserAction('shareTab', { tabId: 42 })
      for (let i = 0; i < 40 && !tools.external.hasPendingSharedTabs(); i++) {
        await new Promise((r) => setTimeout(r, 15))
      }
      expect(tools.external.hasPendingSharedTabs()).toBe(true)

      // 3. Session's first browser_snapshot automatically claims the staged tab and snapshots it.
      const snap = await tools.call(2, 'sess-ext', 'browser_snapshot', {})
      expect('result' in snap).toBe(true)
      if ('result' in snap) {
        expect(snap.result.text).toContain('http://127.0.0.1:3000/app')
        expect((snap.result.value as { snapshot: string }).snapshot).toContain(
          'Extension Heading: Local App',
        )
      }
      expect(chromeExt.attachedTabs.has(42)).toBe(true)

      // 4. browser_upload_file is cleanly refused in extension mode (upstream contract).
      const upload = await tools.call(3, 'sess-ext', 'browser_upload_file', {
        selector: 'input[type="file"]',
        paths: [join(root, 'a.txt')],
      })
      expect('error' in upload && upload.error.code).toBe('unavailable')

      // 5. TakeOver / HandBack updates control and notifies handedBack; revokeTab detaches cleanly.
      expect(tools.takeOver('sess-ext')).toBe(true)
      expect(tools.control('sess-ext').kind).toBe('you')
      expect(tools.handBack('sess-ext')).toBe(true)
      expect(handedBackCalls.length).toBe(1)
      expect(handedBackCalls[0]?.sessionId).toBe('sess-ext')

      tools.turnEnded('sess-ext')
      expect(tools.control('sess-ext').kind).toBe('idle')
      await tools.revokeTab('sess-ext', 'ext:chrome-work-1:42')
      expect(chromeExt.detachedTabs).toContain(42)
    } finally {
      chromeExt.close()
      edgeExt.close()
      await tools.shutdown()
      await rm(root, { recursive: true, force: true })
    }
  })
})
