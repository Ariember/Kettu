// Run alone with `node native/desktop/preview/live-services.test.mjs`.
// Verifies remote workspace registration isolation in LiveServices (no local runtime,
// no local disk readBytes in FilesService, strict remote service allowlist) and local
// runtime lifecycle invariants (lazy AccountService binding, external RemoteHub ownership).
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

// Minimal valid 1x1 PNG so a real local file exists at the preview target path.
const TINY_PNG = Buffer.from(
  '89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489' +
    '0000000d49444154789c63000100000500010d0a2db40000000049454e44ae426082',
  'hex',
)

const DISALLOWED_REMOTE_SERVICES = [
  'settings',
  'account',
  'terminal',
  'linkpreview',
  'drafts',
  'hosts',
  'hosting',
  'remote',
  'rd',
  'ssh',
  'sharing',
  'devices',
]

function makeBindings(overrides = {}) {
  return {
    port: {
      async request(method) {
        throw new Error(`unexpected port request: ${method}`)
      },
    },
    sessionDirectory: { get: () => undefined, list: () => [] },
    projectForPin: () => undefined,
    restoredProject: async () => undefined,
    listed: () => false,
    activeOptions: () => undefined,
    draftOptions: () => undefined,
    project: () => '',
    workspace: () => '',
    session: () => '',
    ...overrides,
  }
}

async function verifyLazyServices(LiveServices) {
  const frames = []
  const services = new LiveServices(makeBindings(), (frame) => frames.push(frame))
  const request = (token) =>
    services.process({ op: 'service', service: 'insights', id: 0, token, data: {} })
  const loading = Promise.withResolvers()
  let loads = 0
  let created = 0
  let closed = 0
  services.create = () => {
    loads++
    if (loads === 1) return Promise.reject(new Error('private import detail'))
    return loading.promise
  }
  request(1)
  await services.drain()
  assert.equal(frames[0].error, 'request_failed')
  request(2)
  request(3)
  await setImmediate()
  assert.equal(loads, 2, 'concurrent requests share the next import after failure')
  loading.resolve(() => {
    created++
    return {
      async handle(_id, token) {
        return { token }
      },
      async close() {
        closed++
      },
    }
  })
  await services.drain()
  assert.deepEqual(
    frames.slice(1).map((frame) => frame.data.token),
    [2, 3],
  )
  assert.equal(created, 1)
  await services.close()
  assert.equal(closed, 1)

  const late = Promise.withResolvers()
  const closing = new LiveServices(makeBindings(), () => assert.fail('reply after shutdown'))
  let started = false
  closing.create = () => {
    started = true
    return late.promise
  }
  closing.process({ op: 'service', service: 'market', id: 0, token: 1, data: {} })
  await setImmediate()
  assert.equal(started, true)
  const done = closing.close()
  late.resolve(() => {
    created++
  })
  await done
  assert.equal(created, 1, 'an import settling after shutdown must not construct a service')
}

export async function verifyLiveServicesIsolation(LiveServices) {
  await verifyLazyServices(LiveServices)
  // 1. Remote mode ignores any local DesktopRuntime and rejects every non-whitelisted service.
  let bindAccountCalls = 0
  let bindTerminalCalls = 0
  let deviceHostRequests = 0
  let deviceHostCloses = 0
  let restoreSubCalls = 0
  let externalHubClosed = 0
  const fakeRuntime = {
    onShowWindow: () => assert.fail('remote window bound local focus listener'),
    profile: path.join(tmpdir(), 'should-never-be-read'),
    decisionRenderer: {
      bindEmitter() {
        assert.fail('remote bound the local decision renderer')
      },
      unbindEmitter() {
        assert.fail('remote closed the local decision renderer')
      },
    },
    settings: {
      locale: () => 'zh-CN',
      cloud: () => true,
      onRestoreLastSessionDisable: () => {
        restoreSubCalls += 1
        return () => {}
      },
    },
    agentsReady: async () => {},
    remoteHub: {
      async close() {
        externalHubClosed += 1
      },
    },
    remoteCalls: {
      bindAccountContext() {
        assert.fail('remote workspace bound a local account')
      },
    },
    marketCalls: {
      bindAccount() {
        bindAccountCalls += 1
      },
    },
    terminalBinding: {
      bind() {
        bindTerminalCalls += 1
        return () => {}
      },
    },
    deviceHost: {
      async request() {
        deviceHostRequests += 1
        throw new Error('remote mode must never call local deviceHost')
      },
      async close() {
        deviceHostCloses += 1
      },
    },
  }

  const remoteFrames = []
  const remotePortCalls = []
  const remoteDenied = new LiveServices(
    makeBindings({
      port: {
        async request(method) {
          remotePortCalls.push(method)
          throw new Error(`disallowed service must not call port: ${method}`)
        },
      },
    }),
    (frame) => remoteFrames.push(frame),
    fakeRuntime,
    true,
  )

  assert.equal(bindAccountCalls, 0, 'remote mode must not bind local marketCalls account callback')
  assert.equal(bindTerminalCalls, 0, 'remote mode must not bind local terminalBinding')
  assert.equal(restoreSubCalls, 0, 'remote mode must not subscribe to local settings restore hook')
  let PreviewError
  assert.throws(
    () => remoteDenied.ensureAccount(),
    (error) => {
      PreviewError = error.constructor
      return /operation_restricted/.test(String(error))
    },
  )
  assert.throws(() => remoteDenied.ensureRemoteHub(), /operation_restricted/)

  let token = 1
  for (const service of DISALLOWED_REMOTE_SERVICES) {
    remoteDenied.process({
      op: 'service',
      id: 0,
      service,
      token: token++,
      data: { action: 'list' },
    })
  }
  await remoteDenied.drain()

  assert.equal(remoteFrames.length, DISALLOWED_REMOTE_SERVICES.length)
  for (const frame of remoteFrames) {
    assert.equal(
      frame.error,
      'operation_restricted',
      `${frame.service} must be blocked in remote mode`,
    )
  }
  assert.deepEqual(remotePortCalls, [], 'blocked remote services must never touch port')
  assert.equal(remoteDenied.instances.size, 0)
  await remoteDenied.close()
  assert.equal(externalHubClosed, 0)
  assert.equal(deviceHostRequests, 0)
  assert.equal(deviceHostCloses, 0)

  const marketFrames = []
  let remoteCloud = { enabled: false, marketplaceCatalog: false }
  let directoryReads = 0
  const remoteMarket = new LiveServices(
    makeBindings({
      port: {
        async request(method) {
          if (method === 'market.community') {
            directoryReads++
            return { items: [], total: 0, next: null, yours: [] }
          }
          throw new Error('Unexpected market call')
        },
      },
    }),
    (frame) => marketFrames.push(frame),
    fakeRuntime,
    true,
    undefined,
    { getSettings: async () => ({ cloud: remoteCloud, marketplace: { mcp: [], skills: [] } }) },
  )
  for (const catalog of [false, true, false]) {
    remoteCloud = { enabled: false, marketplaceCatalog: catalog }
    const current = token++
    remoteMarket.process({
      op: 'service',
      id: 0,
      token: current,
      service: 'market',
      data: { action: 'communityPage' },
    })
    await remoteMarket.drain()
    const answer = marketFrames.find((frame) => frame.token === current)
    if (catalog) assert.equal(answer?.data?.action, 'communityPage')
    else assert.equal(answer?.error, 'operation_restricted')
  }
  assert.equal(directoryReads, 1)
  await remoteMarket.close()

  const bridgeCalls = []
  const bridgeFrames = []
  const bridgeRemote = new LiveServices(
    makeBindings({
      port: {
        async request(method) {
          bridgeCalls.push(method)
          return { state: 'ready' }
        },
      },
    }),
    (frame) => bridgeFrames.push(frame),
    undefined,
    true,
  )
  bridgeRemote.process({
    op: 'service',
    id: 0,
    service: 'providerBridge',
    token: 15,
    data: { action: 'ensure' },
  })
  await bridgeRemote.drain()
  assert.deepEqual(bridgeCalls, ['protocolBridge.ensure'])
  assert.equal(bridgeFrames.find((frame) => frame.token === 15)?.data?.state, 'ready')
  await bridgeRemote.close()

  const migrations = []
  const imported = []
  const remoteImport = new LiveServices(
    makeBindings({
      port: {
        async request(method) {
          migrations.push(method)
          if (method === 'migration.detect') return { sources: [], cache: { cached: false } }
          throw new Error('Unexpected migration RPC')
        },
      },
    }),
    (frame) => imported.push(frame),
    undefined,
    true,
  )
  remoteImport.process({
    op: 'service',
    id: 0,
    service: 'migration',
    token: 27,
    data: { action: 'migration.detect' },
  })
  await remoteImport.drain()
  assert.deepEqual(migrations, ['migration.detect'])
  assert.equal(imported.find((frame) => frame.token === 27)?.data?.action, 'migration.detect')
  await remoteImport.close()

  const avatarCalls = []
  const avatarPort = (who) => ({
    async request(method) {
      assert.equal(method, 'avatarPacks.list')
      avatarCalls.push(who)
      return { packs: [] }
    },
  })
  const avatarFrames = []
  const remoteAvatars = new LiveServices(
    makeBindings({
      port: avatarPort('studio'),
      avatarSource: { targetHostId: 'studio', localPort: avatarPort('desktop') },
    }),
    (frame) => avatarFrames.push(frame),
    undefined,
    true,
  )
  remoteAvatars.process({
    op: 'service',
    id: 0,
    service: 'bots',
    token: 28,
    data: { action: 'listAvatarPacks' },
  })
  await remoteAvatars.drain()
  assert.deepEqual(avatarCalls, ['studio', 'desktop'])
  assert.deepEqual(avatarFrames.find((frame) => frame.token === 28)?.data, {
    action: 'listAvatarPacks',
    packs: [],
  })
  await remoteAvatars.close()

  // 2. Remote FilesService never reads local disk bytes even when a matching PNG exists locally,
  //    while text reads and Git/Search/Review/Options/Sessions/Projects route strictly via port.
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-services-remote-'))
  try {
    await writeFile(path.join(dir, 'secret.png'), TINY_PNG)
    const calledMethods = []
    const frames = []
    const remoteAllowed = new LiveServices(
      makeBindings({
        port: {
          async request(method, params) {
            calledMethods.push(method)
            if (method === 'files.read') {
              if (params.asText) {
                return {
                  path: params.path,
                  kind: 'text',
                  size: 5,
                  text: 'hello',
                  version: 'v1',
                }
              }
              return {
                path: params.path,
                kind: 'media',
                grant: {
                  kind: 'image',
                  mimeType: 'image/png',
                  size: TINY_PNG.length,
                  width: 1,
                  height: 1,
                },
              }
            }
            if (method === 'git.branches') {
              return {
                current: 'main',
                branches: [{ name: 'main', current: true, worktree: false }],
                remoteBranches: [],
              }
            }
            if (method === 'sessions.search') {
              return { hits: [], indexing: null }
            }
            if (method === 'genui.dismiss') {
              return undefined
            }
            if (method === 'market.community')
              return { items: [], next: 'remote-page', yours: [], signedIn: false, error: null }
            if (method === 'bots.list') return { bots: [], requests: [], channels: [] }
            if (method === 'projects.list') {
              return []
            }
            if (method === 'projects.groups') {
              return []
            }
            if (method === 'projects.noProject') {
              return {}
            }
            if (method === 'sessions.listArchived') {
              return { items: [], hasMore: false, nextCursor: null, total: 0 }
            }
            throw new Error(`unexpected method: ${method}`)
          },
        },
        project: () => dir,
        workspace: () => dir,
        session: () => 'sess-1',
        listed: (id) => id === 'sess-1',
        reviewEntry: (_id, anchor) =>
          anchor === 'anchor-1'
            ? {
                id: 'entry-1',
                kind: 'genui',
                title: 'Card',
                spec: { type: 'card' },
                dismissed: false,
                submitted: false,
              }
            : undefined,
      }),
      (frame) => frames.push(frame),
      fakeRuntime,
      true,
    )

    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'files',
      token: 10,
      data: { action: 'preview', project: dir, path: 'secret.png' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'files',
      token: 11,
      data: { action: 'read', project: dir, path: 'notes.md' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'git',
      token: 12,
      data: { action: 'workspaceBranches', project: dir },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'search',
      token: 13,
      data: { action: 'search', query: 'hello' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'review',
      token: 14,
      data: {
        action: 'decide',
        anchor: 'a'.repeat(64),
        digest: 'b'.repeat(64),
        decision: 'dismiss',
      },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'projects',
      token: 15,
      data: { action: 'list' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'sessions',
      token: 16,
      data: { action: 'listArchived' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      service: 'options',
      token: 17,
      data: { action: 'set', option: 'model', value: 'x' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      token: 18,
      service: 'market',
      data: { action: 'communityPage', kind: 'agent-plugin' },
    })
    remoteAllowed.process({
      op: 'service',
      id: 0,
      token: 19,
      service: 'bots',
      data: { action: 'list' },
    })
    await remoteAllowed.drain()

    const byToken = new Map(frames.map((f) => [f.token, f]))
    assert.equal(byToken.get(18)?.data?.next, 'remote-page')
    assert.deepEqual(byToken.get(19)?.data?.bots, [])
    assert.ok(calledMethods.includes('market.community'))
    assert.ok(calledMethods.includes('bots.list'))
    const preview = byToken.get(10)
    assert.equal(preview?.error, undefined)
    assert.equal(preview?.data?.kind, 'media')
    assert.equal(preview?.data?.reason, 'unsupported')
    assert.equal(preview?.data?.data, undefined, 'remote preview must never read local disk bytes')

    const textRead = byToken.get(11)
    assert.equal(textRead?.data?.kind, 'text')
    assert.equal(textRead?.data?.text, 'hello')

    assert.equal(byToken.get(12)?.error, undefined, 'remote git should succeed via port')
    assert.deepEqual(byToken.get(13)?.data?.hits, [], 'remote search should succeed via port')
    assert.equal(
      byToken.get(14)?.error,
      'not_found',
      'remote review should reach ReviewService instead of operation_restricted',
    )
    assert.notEqual(
      byToken.get(15)?.error,
      'operation_restricted',
      'remote projects should reach ProjectsService instead of operation_restricted',
    )
    assert.ok(calledMethods.includes('projects.list'))
    assert.notEqual(
      byToken.get(16)?.error,
      'operation_restricted',
      'remote sessions should reach SessionsService instead of operation_restricted',
    )
    // Options fails cleanly on invalid request without being blocked by remote registry.
    assert.notEqual(byToken.get(17)?.error, 'operation_restricted')
    assert.ok(calledMethods.includes('files.read'))
    assert.ok(calledMethods.includes('git.branches'))
    assert.ok(calledMethods.includes('sessions.search'))
    await remoteAllowed.close()
  } finally {
    await rm(dir, { recursive: true, force: true })
  }

  // 2b. Remote terminal is instantiated ONLY when remote=true and remoteTerminal is provided;
  //     when disallowed it returns operation_restricted and never falls back to local TerminalService.
  let remoteTermAllowed = false
  const remoteTermCalls = []
  const remoteTermFrames = []
  const remoteTermPortCalls = []
  const projectLookups = []
  const fakeRemoteTerminalPort = {
    allowed: () => remoteTermAllowed,
    onAllowedChange: () => () => {},
    onEvent: () => () => {},
    async request(method, params) {
      remoteTermCalls.push({ method, params })
      if (method === 'terminals.list') return []
      throw new Error(`unexpected remote terminal method: ${method}`)
    },
  }
  const remoteWithTerminal = new LiveServices(
    makeBindings({
      port: {
        async request(method) {
          remoteTermPortCalls.push(method)
          throw new Error('The cached project must be enough to open the terminal menu')
        },
      },
      projectDirectory: {
        get(path) {
          projectLookups.push(path)
          return { path, name: 'repo', folders: ['/home/alice/repo', '/home/alice/server'] }
        },
      },
      project: () => '/home/alice/repo',
      workspace: () => '/home/alice/repo',
      session: () => {
        throw new PreviewError('session_not_started')
      },
    }),
    (frame) => remoteTermFrames.push(frame),
    fakeRuntime,
    true,
    fakeRemoteTerminalPort,
  )
  remoteWithTerminal.process({
    op: 'service',
    id: 0,
    service: 'terminal',
    token: 30,
    data: { action: 'list', project: '/home/alice/repo' },
  })
  await remoteWithTerminal.drain()
  assert.equal(
    remoteTermFrames.find((f) => f.token === 30)?.error,
    'operation_restricted',
    'remote terminal must reject with operation_restricted when allowed() is false',
  )
  assert.deepEqual(remoteTermCalls, [])
  assert.deepEqual(remoteTermPortCalls, [])

  assert.deepEqual(projectLookups, [])
  remoteTermAllowed = true
  remoteWithTerminal.process({
    op: 'service',
    id: 0,
    service: 'terminal',
    token: 31,
    data: { action: 'list', project: '/home/alice/repo' },
  })
  await remoteWithTerminal.drain()
  assert.equal(
    remoteTermFrames.find((f) => f.token === 31)?.error,
    undefined,
    'remote terminal should succeed via dedicated RemoteTerminalPort when allowed() is true',
  )
  assert.ok(remoteTermCalls.some((c) => c.method === 'terminals.list'))
  assert.deepEqual(remoteTermPortCalls, [])
  assert.deepEqual(projectLookups, ['/home/alice/repo'])
  const choices = remoteTermFrames.find((f) => f.token === 31).data.folderOptions
  assert.deepEqual(
    choices.map((row) => row.name),
    ['repo', 'server'],
  )
  assert.deepEqual(
    choices.map((row) => row.isCurrent),
    [true, false],
  )
  await remoteWithTerminal.close()

  // 3. Local mode keeps bindAccount lazy/unique, respects external remoteHub ownership,
  //    blocks post-close callbacks, and keeps repeat close() idempotent.
  let boundRemoteAccount = null
  let unbindCount = 0
  let boundGetter = null
  let accountCreations = 0
  let accountCloses = 0
  let localExternalHubCloses = 0
  const externalHub = {
    async close() {
      localExternalHubCloses += 1
    },
  }
  const localFrames = []
  let showWindow
  const localServices = new LiveServices(makeBindings(), (frame) => localFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-local-profile'),
    onShowWindow(listener) {
      showWindow = listener
      return () => {
        showWindow = undefined
      }
    },
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    remoteHub: externalHub,
    remoteCalls: {
      bindAccountContext(deps) {
        boundRemoteAccount = deps
        return () => {
          unbindCount++
        }
      },
    },
    marketCalls: {
      bindAccount(getter) {
        boundGetter = getter
      },
    },
  })

  assert.equal(typeof boundGetter, 'function')
  assert.equal(localServices.instances.size, 0)
  const origCreate = localServices.create.bind(localServices)
  localServices.create = (name) => {
    if (name === 'account') {
      accountCreations += 1
      return {
        async handle() {
          return { state: 'signed-out' }
        },
        async close() {
          accountCloses += 1
        },
      }
    }
    return origCreate(name)
  }

  const accA = boundGetter()
  const accB = boundGetter()
  assert.equal(boundRemoteAccount.account(), accA)
  assert.equal(typeof boundRemoteAccount.ownRelayKeys, 'function')
  assert.equal(accA, accB)
  assert.equal(accountCreations, 1)
  localServices.process({
    op: 'service',
    id: 0,
    service: 'account',
    token: 1,
    data: { action: 'status' },
  })
  await localServices.drain()
  assert.equal(accountCreations, 1)
  assert.equal(localFrames[0]?.data?.state, 'signed-out')
  assert.equal(localServices.ensureRemoteHub(), externalHub)

  // Local mode without runtime.hostingHost must refuse hosting with operation_restricted.
  localServices.process({
    op: 'service',
    id: 0,
    service: 'hosting',
    token: 2,
    data: { action: 'status' },
  })
  await localServices.drain()
  assert.equal(
    localFrames.find((frame) => frame.token === 2)?.error,
    'operation_restricted',
    'hosting must require runtime.hostingHost',
  )

  // Local mode without runtime.native must reject providerBridge and sharing immediately.
  localServices.process({
    op: 'service',
    id: 0,
    service: 'providerBridge',
    token: 3,
    data: { action: 'status' },
  })
  localServices.process({
    op: 'service',
    id: 0,
    service: 'sharing',
    token: 4,
    data: { action: 'status' },
  })
  await localServices.drain()
  assert.equal(
    localFrames.find((frame) => frame.token === 3)?.error,
    'operation_restricted',
    'providerBridge must require local runtime.native',
  )
  assert.equal(
    localFrames.find((frame) => frame.token === 4)?.error,
    'operation_restricted',
    'sharing must require local runtime.native',
  )

  // Local mode without runtime.deviceHost must reject devices immediately.
  localServices.process({
    op: 'service',
    id: 0,
    service: 'devices',
    token: 5,
    data: { action: 'list' },
  })
  await localServices.drain()
  assert.equal(
    localFrames.find((frame) => frame.token === 5)?.error,
    'operation_restricted',
    'devices must require local runtime.deviceHost',
  )

  const renderFrames = []
  let renderPush
  const answers = []
  const render = new LiveServices(makeBindings(), (frame) => renderFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-decision-render'),
    settings: { locale: () => 'en', cloud: () => false },
    decisionRenderer: {
      bindEmitter(fn) {
        renderPush = fn
      },
      unbindEmitter() {
        renderPush = undefined
      },
      handleDecisionRenderAnswer(data) {
        answers.push(data)
        return { ok: true, matched: data.callId === 17 }
      },
    },
  })
  const document = { callId: 17, document: '<p>Choose</p>', width: 440, height: 320 }
  renderPush(document)
  assert.deepEqual(renderFrames.shift(), {
    v: 1,
    op: 'service',
    service: 'review',
    id: 0,
    token: 0,
    data: { event: 'decisionRenderRequest', ...document },
  })
  const answer = { action: 'decisionRenderAnswer', callId: 17, pngBase64: null }
  render.process({ op: 'service', id: 0, service: 'review', token: 19, data: answer })
  await render.drain()
  assert.deepEqual(answers, [answer])
  assert.deepEqual(renderFrames.shift().data, { ok: true, matched: true })
  await render.close()
  assert.equal(renderPush, undefined)

  const sshFrames = []
  const methods = []
  const probe = Promise.withResolvers()
  const ssh = new LiveServices(
    makeBindings({
      port: {
        async request(method) {
          methods.push(method)
          switch (method) {
            case 'ssh.probeDraft':
              await probe.promise
              return { status: 'cancelled' }
            case 'ssh.claimSignIn':
              return { claimed: true }
            case 'ssh.answerSignIn':
              return { accepted: true }
            case 'ssh.cancelDraftProbe':
              return
            default:
              throw new Error('Unexpected SSH call')
          }
        },
      },
    }),
    (frame) => sshFrames.push(frame),
    {
      profile: path.join(tmpdir(), 'kettu-ssh-request'),
      settings: { locale: () => 'en', cloud: () => false },
      agentsReady: async () => {},
      ssh: { credentialIds: async () => new Set(['worker-login']) },
    },
  )
  // An agent may request an interactive SSH prompt before the SSH settings page was opened.
  ssh.receive({ type: 'ssh.signInOffer', askId: 'login-01' })
  assert.ok(sshFrames.some((frame) => frame.token === 0 && frame.data?.event === 'signInOffer'))
  const sendSsh = (token, data) =>
    ssh.process({ op: 'service', id: 0, service: 'ssh', token, data })
  sendSsh(1, {
    action: 'probeDraft',
    requestId: 'check',
    host: 'server.example',
    port: 22,
    username: 'ops',
    login: { kind: 'saved', credentialId: 'worker-login' },
    signIn: true,
  })
  await setImmediate()
  try {
    assert.deepEqual(methods, ['ssh.probeDraft'])
    sendSsh(2, { action: 'claimSignIn', askId: 'login-01' })
    sendSsh(3, { action: 'answerSignIn', askId: 'login-01', round: 1, answers: null })
    sendSsh(4, { action: 'cancelDraftProbe', requestId: 'check' })
    await setImmediate()
    assert.deepEqual(
      sshFrames
        .filter((f) => f.token)
        .map((f) => f.token)
        .sort(),
      [2, 3, 4],
    )
    assert.ok(sshFrames.every((f) => !f.error))
  } finally {
    probe.resolve()
    await ssh.drain()
    await ssh.close()
  }
  assert.equal(sshFrames.at(-1)?.token, 1)

  // projects.add waits for the user inside the action, so its answer must run independently.
  const projectGate = Promise.withResolvers()
  const projectFrames = []
  const plugin = new LiveServices(makeBindings(), (frame) => projectFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-local-project-add'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
  })
  plugin.create = () => ({
    async handle(_id, _token, data) {
      if (data.action === 'controls.runAction') await projectGate.promise
      return { action: data.action }
    },
    async close() {},
  })
  const askProject = (token, action) =>
    plugin.process({ op: 'service', service: 'market', id: 0, token, data: { action } })
  askProject(1, 'controls.runAction')
  askProject(2, 'views.pendingProjectAdds')
  askProject(3, 'views.answerProjectAdd')
  await setImmediate()
  try {
    assert.deepEqual(projectFrames.map((frame) => frame.token).sort(), [2, 3])
    assert.ok(projectFrames.every((frame) => !frame.error))
  } finally {
    projectGate.resolve()
    await plugin.drain()
    await plugin.close()
  }
  assert.equal(projectFrames.at(-1)?.token, 1)

  // providerBridge install and cancel use separate lanes, and close() must never block
  // waiting for in-flight providerBridge or sharing downloads to finish on their own.
  const nativeOrder = []
  const bridgeInstallGate = Promise.withResolvers()
  const sharingInstallGate = Promise.withResolvers()
  const nativeFrames = []
  const localWithNative = new LiveServices(makeBindings(), (frame) => nativeFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-local-native'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    native: {},
  })
  localWithNative.create = (name) => {
    if (name === 'providerBridge') {
      return {
        async handle(_id, token, data) {
          nativeOrder.push(`bridge:${data.action}:${token}`)
          if (data.action === 'install') {
            await bridgeInstallGate.promise
          }
          return { action: data.action }
        },
        async close() {
          nativeOrder.push('close:providerBridge')
        },
      }
    }
    if (name === 'sharing') {
      return {
        async handle(_id, token, data) {
          nativeOrder.push(`sharing:${data.action}:${token}`)
          if (data.action === 'install') {
            await sharingInstallGate.promise
          }
          return { action: data.action }
        },
        async close() {
          nativeOrder.push('close:sharing')
        },
      }
    }
    throw new Error(`unexpected service: ${name}`)
  }
  localWithNative.process({
    op: 'service',
    id: 0,
    service: 'providerBridge',
    token: 20,
    data: { action: 'install', confirmed: true, revision: 1 },
  })
  localWithNative.process({
    op: 'service',
    id: 0,
    service: 'providerBridge',
    token: 21,
    data: { action: 'cancel' },
  })
  localWithNative.process({
    op: 'service',
    id: 0,
    service: 'sharing',
    token: 22,
    data: { action: 'install', confirmed: true, revision: 1 },
  })
  await setImmediate()
  assert.ok(
    nativeFrames.some((frame) => frame.service === 'providerBridge' && frame.token === 21),
    'providerBridge cancel must not queue behind an in-flight install',
  )
  // Close completes promptly even while both install promises remain unresolved.
  await localWithNative.close()
  assert.ok(nativeOrder.includes('close:sharing'))
  assert.ok(nativeOrder.includes('close:providerBridge'))
  bridgeInstallGate.resolve()
  sharingInstallGate.resolve()
  await setImmediate()

  // Local mode hosting must serialize requests and stop before other early services on close().
  const hostingOrder = []
  const hostGate = Promise.withResolvers()
  const localWithHosting = new LiveServices(makeBindings(), () => {}, {
    profile: path.join(tmpdir(), 'kettu-local-hosting'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    hostingHost: { connect: () => 'port-1' },
  })
  localWithHosting.create = (name) => {
    if (name === 'hosting') {
      return {
        async handle(_id, token, data) {
          hostingOrder.push(`start:${data.action}:${token}`)
          if (token === 1) await hostGate.promise
          hostingOrder.push(`end:${data.action}:${token}`)
          return { ok: true }
        },
        async close() {
          hostingOrder.push('close:hosting')
          hostGate.resolve()
        },
      }
    }
    if (name === 'account') {
      return {
        async handle() {
          return { state: 'signed-out' }
        },
        async close() {
          hostingOrder.push('close:account')
        },
      }
    }
    throw new Error(`unexpected service: ${name}`)
  }
  localWithHosting.process({
    op: 'service',
    id: 0,
    service: 'account',
    token: 10,
    data: { action: 'status' },
  })
  await localWithHosting.drain()
  localWithHosting.process({
    op: 'service',
    id: 0,
    service: 'hosting',
    token: 1,
    data: { action: 'status' },
  })
  localWithHosting.process({
    op: 'service',
    id: 0,
    service: 'hosting',
    token: 2,
    data: { action: 'stop' },
  })
  await setImmediate()
  await localWithHosting.close()
  assert.equal(hostingOrder[0], 'start:status:1')
  assert.equal(hostingOrder[1], 'close:hosting', 'close() must stop hosting first')
  assert.ok(
    hostingOrder.indexOf('close:hosting') < hostingOrder.indexOf('close:account'),
    'hosting close must precede other early closes',
  )
  assert.equal(
    hostingOrder.includes('start:stop:2'),
    false,
    'serialized second hosting command must not start after close begins',
  )

  // 4. Local ensureRemoteHub() lazily binds relay account once, disables relay on cloud
  //    disable, unbinds on close, and keeps hosts enableRelay/refreshRelay off the disable/list lane.
  let relayBindCalls = 0
  let relayUnbindCalls = 0
  let relayDisableCalls = 0
  let relayAccountResolver = null
  let relayCloudGetter = null
  let cloudEnabled = true
  let cloudDisableCb = null
  let relayAccountCreated = 0
  const relayHub = {
    relay: {
      bindAccount(resolveAccount, cloud) {
        relayBindCalls += 1
        relayAccountResolver = resolveAccount
        relayCloudGetter = cloud
        return () => {
          relayUnbindCalls += 1
        }
      },
      disable() {
        relayDisableCalls += 1
      },
    },
    async close() {},
  }
  const relayOrder = []
  const relayEnableGate = Promise.withResolvers()
  const relayFrames = []
  const localWithRelay = new LiveServices(makeBindings(), (frame) => relayFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-local-relay'),
    settings: {
      locale: () => 'en',
      cloud: () => cloudEnabled,
      onCloudDisable(listener) {
        cloudDisableCb = listener
        return () => {
          if (cloudDisableCb === listener) cloudDisableCb = null
        }
      },
    },
    agentsReady: async () => {},
    remoteHub: relayHub,
  })
  // Construction is completely lazy: no relay bind, no account creation.
  assert.equal(relayBindCalls, 0)
  assert.equal(relayAccountCreated, 0)

  const originalCreate = localWithRelay.create.bind(localWithRelay)
  localWithRelay.create = (name) => {
    if (name === 'account') {
      relayAccountCreated += 1
      return {
        async handle() {
          return { state: 'signed-out' }
        },
        async close() {
          relayOrder.push('close:account')
        },
      }
    }
    if (name === 'hosts') {
      // Simulate real HostsService acquiring the shared RemoteHub lazily on first create.
      localWithRelay.ensureRemoteHub()
      return {
        async handle(_id, token, data) {
          relayOrder.push(`hosts:${data.action}:${token}`)
          if (data.action === 'enableRelay' || data.action === 'refreshRelay') {
            await relayEnableGate.promise
          }
          return { action: data.action }
        },
        async close() {
          relayOrder.push('close:hosts')
        },
      }
    }
    return originalCreate(name)
  }

  // First ensureRemoteHub() binds relay once without instantiating AccountService.
  assert.equal(localWithRelay.ensureRemoteHub(), relayHub)
  assert.equal(localWithRelay.ensureRemoteHub(), relayHub)
  assert.equal(relayBindCalls, 1, 'relay.bindAccount must run once on first ensureRemoteHub()')
  assert.equal(relayAccountCreated, 0, 'binding relay must not eagerly instantiate AccountService')
  assert.equal(relayCloudGetter(), true)

  // Cloud disable immediately disables relay.
  cloudEnabled = false
  cloudDisableCb?.()
  assert.equal(relayDisableCalls, 1, 'disabling cloud must invoke relay.disable()')
  assert.equal(relayCloudGetter(), false)

  // enableRelay does NOT block disableRelay or list, while list/pair stay ordered on the hosts lane.
  localWithRelay.process({
    op: 'service',
    id: 0,
    service: 'hosts',
    token: 40,
    data: { action: 'enableRelay', confirmed: true, revision: 1 },
  })
  localWithRelay.process({
    op: 'service',
    id: 0,
    service: 'hosts',
    token: 41,
    data: { action: 'disableRelay' },
  })
  localWithRelay.process({
    op: 'service',
    id: 0,
    service: 'hosts',
    token: 42,
    data: { action: 'list' },
  })
  await setImmediate()
  assert.ok(
    relayFrames.some((frame) => frame.service === 'hosts' && frame.token === 41),
    'disableRelay must not queue behind an in-flight enableRelay',
  )
  assert.ok(
    relayFrames.some((frame) => frame.service === 'hosts' && frame.token === 42),
    'list must remain responsive on the hosts lane while enableRelay is pending',
  )
  assert.ok(
    relayOrder.indexOf('hosts:disableRelay:41') < relayOrder.indexOf('hosts:list:42'),
    'normal hosts actions must preserve their serial order',
  )

  // Resolving account through relayAccountResolver lazily creates AccountService once.
  const boundAccount = relayAccountResolver()
  assert.ok(boundAccount)
  assert.equal(relayAccountCreated, 1)

  relayEnableGate.resolve()
  await localWithRelay.drain()
  await localWithRelay.close()
  assert.equal(relayUnbindCalls, 1, 'close() must unbind relay account cleanly')
  assert.equal(cloudDisableCb, null, 'close() must unsubscribe cloud-disable listener')
  assert.throws(
    () => relayAccountResolver(),
    /operation_restricted/,
    'post-close relay account resolver must refuse access',
  )

  showWindow()
  assert.deepEqual(localFrames.at(-1), { v: 1, op: 'showwindow' })
  const closeA = localServices.close()
  const closeB = localServices.close()
  assert.equal(closeA, closeB)
  await Promise.all([closeA, closeB])
  await localServices.close()
  assert.equal(showWindow, undefined)
  assert.equal(accountCloses, 1)
  assert.equal(localExternalHubCloses, 0)
  assert.equal(unbindCount, 1)
  assert.throws(() => boundGetter(), /operation_restricted/)
  assert.throws(() => localServices.ensureRemoteHub(), /operation_restricted/)
}

export async function verifyLocalTerminalBindingIntegration(LiveServices, LiveTerminalBinding) {
  await verifyDeferredTerminal(LiveServices, LiveTerminalBinding)
  // 5. Local terminalBinding lazily shares one TerminalService instance across host:terminal-call,
  //    host:terminal-turn-ended and UI requests, never deadlocks on re-entrant runReply ->
  //    sessions.runCommand -> host:terminal-call, and settles pending calls cleanly on close().
  const terminalBinding = new LiveTerminalBinding()
  const hostAnswers = []
  const fakeHost = {
    terminalResult(callId, answer) {
      hostAnswers.push([callId, answer])
    },
  }
  const events = []
  const frames = []
  let terminalCreations = 0
  let terminalCloses = 0
  let waitGate = null

  const localServices = new LiveServices(
    makeBindings({
      port: {
        async request(method, params) {
          if (method === 'sessions.runCommand') {
            events.push(`port:${method}:${params.sessionId}`)
            // Simulate AgentHost synchronously emitting host:terminal-call while
            // TerminalService.handle('runReply') is still running on the terminal:0 lane.
            let resolveCall
            const replyPromise = new Promise((resolve) => {
              resolveCall = resolve
            })
            terminalBinding.handle(
              {
                terminalResult(_callId, answer) {
                  resolveCall(answer)
                },
              },
              {
                type: 'host:terminal-call',
                callId: 101,
                call: {
                  kind: 'reply',
                  sessionId: params.sessionId,
                  agentId: 'codex',
                  folder: '/tmp/ws',
                  command: params.command,
                  fromDevice: false,
                },
              },
            )
            const answer = await replyPromise
            if ('error' in answer) throw new Error(answer.error.code)
            return { terminalId: answer.result.terminal.id, notified: params.notify }
          }
          throw new Error(`unexpected port method: ${method}`)
        },
      },
      terminalRow: (sessionId) => (sessionId === 'sess-live' ? 0 : undefined),
      replyCommand: () => true,
    }),
    (frame) => frames.push(frame),
    {
      profile: path.join(tmpdir(), 'kettu-local-terminal-binding'),
      settings: { locale: () => 'en', cloud: () => false },
      agentsReady: async () => {},
      terminalBinding,
    },
  )

  // Construction is completely lazy: no TerminalService created yet.
  assert.equal(localServices.instances.size, 0)
  terminalBinding.handle(fakeHost, {
    type: 'host:terminal-turn-ended',
    sessionId: 'sess-live',
  })
  assert.equal(localServices.instances.size, 0)

  const origCreate = localServices.create.bind(localServices)
  localServices.create = (name) => {
    if (name === 'terminal') {
      terminalCreations += 1
      return {
        async handle(_id, _token, data) {
          events.push(`ui:${data.action}`)
          if (data.action === 'runReply') {
            const res = await localServices.bindings.port.request('sessions.runCommand', {
              sessionId: 'sess-live',
              command: data.command,
              notify: true,
            })
            return { action: 'runReply', terminal: res.terminalId, notified: res.notified }
          }
          return { action: data.action }
        },
        async agentCall(call) {
          events.push(`agent:${call.kind}:${call.sessionId}`)
          if (call.kind === 'wait' && waitGate) return waitGate.promise
          return {
            result: {
              kind: 'terminal',
              terminal: {
                id: 'term-1',
                title: 'sh',
                name: null,
                namedBy: null,
                busy: false,
                exitCode: null,
                password: false,
                opener: 'reply',
                usable: true,
              },
            },
          }
        },
        turnEnded(sessionId) {
          events.push(`turnEnded:${sessionId}`)
        },
        async close() {
          terminalCloses += 1
        },
      }
    }
    return origCreate(name)
  }

  // Re-entrant runReply must complete without deadlocking on the terminal:0 lane.
  localServices.process({
    op: 'service',
    id: 0,
    service: 'terminal',
    token: 1,
    data: { action: 'runReply', command: 'echo ok', notify: true, confirmed: true },
  })
  await localServices.drain()
  assert.equal(terminalCreations, 1)
  assert.deepEqual(events, [
    'ui:runReply',
    'port:sessions.runCommand:sess-live',
    'agent:reply:sess-live',
  ])
  assert.equal(frames[0]?.error, undefined)
  assert.equal(frames[0]?.data?.terminal, 'term-1')

  // turn-ended now routes to the same instantiated TerminalService.
  terminalBinding.handle(fakeHost, { type: 'host:terminal-turn-ended', sessionId: 'sess-live' })
  assert.equal(events.at(-1), 'turnEnded:sess-live')
  assert.equal(terminalCreations, 1)

  // In-flight host:terminal-call settles immediately on LiveServices.close() without hanging.
  waitGate = Promise.withResolvers()
  terminalBinding.handle(fakeHost, {
    type: 'host:terminal-call',
    callId: 202,
    call: { kind: 'wait', sessionId: 'sess-live', terminalId: 'term-1', lines: 50 },
  })
  await setImmediate()
  assert.equal(hostAnswers.length, 0)
  await localServices.close()
  assert.equal(terminalCloses, 1)
  assert.equal(hostAnswers.length, 1)
  assert.equal(hostAnswers[0][0], 202)
  assert.equal(hostAnswers[0][1].error.code, 'unavailable')

  // Late resolution after close must not double-answer.
  waitGate.resolve({ result: { kind: 'list', terminals: [] } })
  await setImmediate()
  assert.equal(hostAnswers.length, 1)
  await terminalBinding.close()

  // Remote context strips terminalRow and replyCommand even if provided in bindings,
  // and keeps FilesService allowLocalFileActions disabled while local-with-runtime enables it.
  const remoteBindings = makeBindings({
    terminalRow: () => 0,
    replyCommand: () => true,
  })
  const remoteSvc = new LiveServices(remoteBindings, () => {}, undefined, true)
  const remoteFiles = (await remoteSvc.create('files'))()
  assert.equal(remoteFiles.ctx.terminalRow, undefined)
  assert.equal(remoteFiles.ctx.replyCommand, undefined)
  assert.equal(remoteFiles.allowLocalFileActions, false)
  await remoteSvc.close()

  const localNoRuntimeSvc = new LiveServices(makeBindings(), () => {})
  const localNoRuntimeFiles = (await localNoRuntimeSvc.create('files'))()
  assert.equal(localNoRuntimeFiles.allowLocalFileActions, false)
  await localNoRuntimeSvc.close()

  const localWithRuntimeSvc = new LiveServices(makeBindings(), () => {}, {
    profile: path.join(tmpdir(), 'kettu-local-files-actions'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
  })
  const localWithRuntimeFiles = (await localWithRuntimeSvc.create('files'))()
  assert.equal(localWithRuntimeFiles.allowLocalFileActions, true)
  await localWithRuntimeSvc.close()

  // Local devices registration: lazy instantiation, serialized per-service lane,
  // and clean DevicesService close without closing the externally owned deviceHost.
  let localDeviceHostCloses = 0
  let localDevicesCreated = 0
  let localDevicesClosed = 0
  const deviceOrder = []
  const deviceFrames = []
  const fakeDeviceHost = {
    async request(method) {
      deviceOrder.push(`host:${method}`)
      return {}
    },
    async close() {
      localDeviceHostCloses += 1
    },
  }
  const localWithDevices = new LiveServices(makeBindings(), (frame) => deviceFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-local-devices'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    deviceHost: fakeDeviceHost,
  })
  assert.equal(localWithDevices.instances.size, 0)
  const origDeviceCreate = localWithDevices.create.bind(localWithDevices)
  localWithDevices.create = (name) => {
    if (name === 'devices') {
      localDevicesCreated += 1
      return {
        async handle(_id, token, data) {
          deviceOrder.push(`devices:${data.action}:${token}`)
          return { action: data.action }
        },
        async close() {
          localDevicesClosed += 1
          deviceOrder.push('close:devices')
        },
      }
    }
    return origDeviceCreate(name)
  }
  localWithDevices.process({
    op: 'service',
    id: 0,
    service: 'devices',
    token: 70,
    data: { action: 'list' },
  })
  localWithDevices.process({
    op: 'service',
    id: 1,
    service: 'devices',
    token: 71,
    data: { action: 'capture', deviceId: 'dev-1', revision: 1 },
  })
  await localWithDevices.drain()
  assert.equal(localDevicesCreated, 1)
  assert.deepEqual(deviceOrder, ['devices:list:70', 'devices:capture:71'])
  assert.equal(deviceFrames.find((f) => f.token === 70)?.data?.action, 'list')
  assert.equal(deviceFrames.find((f) => f.token === 71)?.data?.action, 'capture')
  await localWithDevices.close()
  assert.equal(localDevicesClosed, 1)
  assert.equal(
    localDeviceHostCloses,
    0,
    'externally owned deviceHost must be closed by live-service',
  )
}

export async function verifyAccountSyncLifecycleWiring(LiveServices) {
  const { mkdtemp, rm } = await import('node:fs/promises')
  const profile = await mkdtemp(path.join(tmpdir(), 'kettu-local-sync-lifecycle-'))
  const events = []
  let localSyncCb = null
  let syncedDataCb = null
  let resumeCb = null
  let privacyCb = null
  let cloudChangeCb = null
  let hostReady = true
  let hideAccount = false

  const frames = []
  const services = new LiveServices(makeBindings(), (frame) => frames.push(frame), {
    profile,
    hostId: async () => 'host-lifecycle-01',
    hostReady: () => hostReady,
    onSyncedDataChanged(listener) {
      syncedDataCb = listener
      return () => {
        if (syncedDataCb === listener) syncedDataCb = null
      }
    },
    onSystemResume(listener) {
      resumeCb = listener
      return () => {
        if (resumeCb === listener) resumeCb = null
      }
    },
    settings: {
      locale: () => 'en',
      cloud: () => false,
      snapshot: () => ({
        appearance: { thisComputerName: 'Lifecycle PC' },
        privacy: { hideAccount },
      }),
      onLocalSyncChange(listener) {
        localSyncCb = listener
        return () => {
          if (localSyncCb === listener) localSyncCb = null
        }
      },
      onPrivacyChange(listener) {
        privacyCb = listener
        return () => {
          if (privacyCb === listener) privacyCb = null
        }
      },
      onCloudChange(listener) {
        cloudChangeCb = listener
        return () => {
          if (cloudChangeCb === listener) cloudChangeCb = null
        }
      },
    },
    agentsReady: async () => {},
  })

  try {
    // Before account is created, local change & resume notifications must not lazily spawn AccountService.
    assert.ok(localSyncCb && syncedDataCb && resumeCb)
    localSyncCb()
    syncedDataCb()
    resumeCb()
    assert.equal(services.instances.has('account'), false)

    const origCreate = services.create.bind(services)
    let createdAccount = null
    services.create = (name) => {
      if (name === 'account') {
        const account = origCreate('account')
        createdAccount = account
        account.resumeSync = async () => {
          events.push('resumeSync')
        }
        account.notifyLocalSyncChange = () => {
          events.push('notifyLocal')
        }
        account.resumeAutomaticSync = () => {
          events.push('resumeAuto')
        }
        account.flushAutomaticSync = async () => {
          const ready = account.runtime.autoSync?.hostReady?.() ?? false
          events.push(`flush:hostReady=${ready}`)
        }
        const origClose = account.close.bind(account)
        account.close = async () => {
          events.push('close:account')
          await origClose()
        }
        return account
      }
      if (name === 'workflows') {
        return {
          async handle() {
            events.push('handle:workflows')
            return { ok: true }
          },
        }
      }
      return origCreate(name)
    }

    // Trigger AccountService instantiation via resumeSync (no syncRelay needed when hostReady is wired).
    services.resumeSync()
    assert.equal(services.instances.has('account'), true)
    assert.ok(createdAccount)
    assert.ok(privacyCb && cloudChangeCb)
    assert.equal(await createdAccount.runtime.hostId(), 'host-lifecycle-01')
    assert.equal(createdAccount.runtime.autoSync?.hostReady?.(), true)

    localSyncCb()
    syncedDataCb()
    resumeCb()
    services.process({
      op: 'service',
      id: 0,
      service: 'workflows',
      token: 88,
      data: { action: 'save' },
    })
    await services.drain()
    assert.deepEqual(events, [
      'resumeSync',
      'notifyLocal',
      'notifyLocal',
      'resumeAuto',
      'handle:workflows',
      'notifyLocal',
    ])

    // Close flushes automatic sync while host is still ready, then closes account and unsubscribes hooks.
    await services.close()
    assert.equal(createdAccount.runtime.autoSync?.hostReady?.(), false)
    assert.equal(events.indexOf('flush:hostReady=true') >= 0, true)
    assert.ok(
      events.indexOf('flush:hostReady=true') < events.indexOf('close:account'),
      'flushAutomaticSync must run before AccountService.close()',
    )
    assert.equal(localSyncCb, null)
    assert.equal(syncedDataCb, null)
    assert.equal(resumeCb, null)
    hostReady = false
  } finally {
    await rm(profile, { recursive: true, force: true })
  }
}

async function verifyDeferredTerminal(LiveServices, LiveTerminalBinding) {
  // A host call can arrive while the UI is loading the same module.
  const lazyTerminalBinding = new LiveTerminalBinding()
  const lazyTermAnswers = []
  const lazyTermFrames = []
  const lazyTermGate = Promise.withResolvers()
  let lazyTermLoads = 0
  let lazyTermConstructed = 0
  let lazyTermClosed = 0
  const lazyTermServices = new LiveServices(makeBindings(), (frame) => lazyTermFrames.push(frame), {
    profile: path.join(tmpdir(), 'kettu-deferred-terminal'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    terminalBinding: lazyTerminalBinding,
  })
  lazyTermServices.create = (name) => {
    if (name === 'terminal') {
      lazyTermLoads += 1
      return lazyTermGate.promise
    }
    throw new Error(`unexpected create(${name})`)
  }
  assert.equal(lazyTermServices.peekLocalTerminalService(), null)
  assert.equal(lazyTermLoads, 0)

  lazyTerminalBinding.handle(
    {
      terminalResult(callId, answer) {
        lazyTermAnswers.push([callId, answer])
      },
    },
    {
      type: 'host:terminal-call',
      callId: 301,
      call: { kind: 'list', sessionId: 'sess-lazy' },
    },
  )
  lazyTermServices.process({
    op: 'service',
    id: 0,
    service: 'terminal',
    token: 81,
    data: { action: 'list' },
  })
  await setImmediate()
  assert.equal(lazyTermLoads, 1, 'terminal call and UI request must share one lazy import')
  lazyTermGate.resolve(() => {
    lazyTermConstructed += 1
    return {
      async handle(_id, _token, data) {
        return { action: data.action, tabs: [] }
      },
      async agentCall() {
        return { result: { kind: 'list', terminals: [] } }
      },
      turnEnded() {},
      async busyTerminals() {
        return { ok: true, items: [{ id: 't1', projectPath: '/ws', title: 'sh' }] }
      },
      async close() {
        lazyTermClosed += 1
      },
    }
  })
  await lazyTermServices.drain()
  await setImmediate()
  assert.equal(lazyTermConstructed, 1)
  assert.deepEqual(lazyTermAnswers, [[301, { result: { kind: 'list', terminals: [] } }]])
  assert.deepEqual(lazyTermFrames.find((f) => f.token === 81)?.data, { action: 'list', tabs: [] })
  assert.deepEqual(await lazyTermServices.peekLocalTerminalService().busyTerminals(), {
    ok: true,
    items: [{ id: 't1', projectPath: '/ws', title: 'sh' }],
  })
  await lazyTermServices.close()
  assert.equal(lazyTermClosed, 1)
  await lazyTerminalBinding.close()

  // Failed lazy terminal import settles host:terminal-call with unavailable.
  const failedTermBinding = new LiveTerminalBinding()
  const failedTermAnswers = []
  const failedTermServices = new LiveServices(makeBindings(), () => {}, {
    profile: path.join(tmpdir(), 'kettu-deferred-terminal-fail'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    terminalBinding: failedTermBinding,
  })
  failedTermServices.create = (name) => {
    if (name === 'terminal') return Promise.reject(new Error('import_failed'))
    throw new Error(`unexpected create(${name})`)
  }
  failedTermBinding.handle(
    {
      terminalResult(callId, answer) {
        failedTermAnswers.push([callId, answer])
      },
    },
    {
      type: 'host:terminal-call',
      callId: 302,
      call: { kind: 'list', sessionId: 'sess-fail' },
    },
  )
  await setImmediate()
  await setImmediate()
  assert.equal(failedTermAnswers.length, 1)
  assert.equal(failedTermAnswers[0][0], 302)
  assert.equal(failedTermAnswers[0][1].error.code, 'unavailable')
  await failedTermServices.close()
  await failedTermBinding.close()

  // Closing mid-import settles host:terminal-call immediately and never constructs TerminalService.
  const closingTermBinding = new LiveTerminalBinding()
  const closingTermAnswers = []
  const closingTermGate = Promise.withResolvers()
  let closingTermConstructed = 0
  const closingTermServices = new LiveServices(makeBindings(), () => {}, {
    profile: path.join(tmpdir(), 'kettu-deferred-terminal-close'),
    settings: { locale: () => 'en', cloud: () => false },
    agentsReady: async () => {},
    terminalBinding: closingTermBinding,
  })
  closingTermServices.create = (name) => {
    if (name === 'terminal') return closingTermGate.promise
    throw new Error(`unexpected create(${name})`)
  }
  closingTermBinding.handle(
    {
      terminalResult(callId, answer) {
        closingTermAnswers.push([callId, answer])
      },
    },
    {
      type: 'host:terminal-call',
      callId: 303,
      call: { kind: 'list', sessionId: 'sess-close' },
    },
  )
  await setImmediate()
  await closingTermServices.close()
  assert.equal(closingTermAnswers.length, 1)
  assert.equal(closingTermAnswers[0][1].error.code, 'unavailable')
  closingTermGate.resolve(() => {
    closingTermConstructed += 1
    return { handle: async () => ({}), agentCall: async () => ({}), turnEnded() {} }
  })
  await setImmediate()
  assert.equal(closingTermConstructed, 0)
  assert.equal(closingTermAnswers.length, 1)
  await closingTermBinding.close()
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const { LiveServices } = await load('live-services.ts')
    const { LiveTerminalBinding } = await load('live-terminal-binding.ts')
    await verifyLiveServicesIsolation(LiveServices)
    await verifyLocalTerminalBindingIntegration(LiveServices, LiveTerminalBinding)
    await verifyAccountSyncLifecycleWiring(LiveServices)
  })
  console.log('Live services isolation checks passed.')
}
