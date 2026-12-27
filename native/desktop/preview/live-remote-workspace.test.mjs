// Run alone with `node native/desktop/preview/live-remote-workspace.test.mjs`.
// Mock-only verification: never touches real user data, remote pairing, network, or local disk.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'

function makeHostStatus(id, overrides = {}) {
  return {
    id,
    name: overrides.name ?? 'Linux Build Box',
    platform: overrides.platform ?? 'Ubuntu 24.04',
    version: overrides.version ?? '1.4.0',
    connection: overrides.connection ?? { state: 'online', address: '127.0.0.1:4444' },
    ssh: overrides.ssh ?? false,
    ...overrides,
  }
}

function makeHostRow(status) {
  return {
    id: status.id,
    name: status.name,
    platform: status.platform,
    online: status.connection.state === 'online',
    state: status.connection.state,
    version: status.version,
    ...(status.connection.state === 'online' ? { via: status.ssh ? 'ssh' : 'direct' } : {}),
  }
}

export async function verifyLiveRemoteWorkspace(
  RemoteWorkspaceService,
  LiveClient,
  protocolHelpers = {},
) {
  const localPortCalls = []
  const emitted = []
  const ctx = {
    profile: '/never-used-profile',
    locale: () => 'en',
    cloud: () => false,
    port: {
      async request(method, params) {
        localPortCalls.push([method, params])
        throw new Error('RemoteWorkspaceService must never touch local ctx.port')
      },
    },
    emit(id, data) {
      emitted.push({ id, data })
    },
  }

  // Track mock RemoteHub state across multiple hosts and generations.
  let hubStarted = 0
  let hubClosed = 0
  const listeners = new Set()
  const hostStatuses = new Map([
    ['host-linux', makeHostStatus('host-linux', { name: 'Dev Linux', platform: 'Ubuntu 24.04' })],
    [
      'host-win',
      makeHostStatus('host-win', { name: 'Win Workstation', platform: 'Windows 11 (26300)' }),
    ],
    [
      'host-offline',
      makeHostStatus('host-offline', {
        name: 'Sleeping Mac',
        platform: 'macOS 26.1',
        connection: { state: 'offline' },
      }),
    ],
    [
      'host-bad-platform',
      makeHostStatus('host-bad-platform', {
        name: 'Unknown Box',
        platform: '',
      }),
    ],
  ])

  const remoteCalls = []
  const portInstances = new Map()
  let portSeq = 0
  let deferredPromptResolve = null
  let linuxProjectPinnedAt = null

  function createRemotePort(hostId) {
    const portId = ++portSeq
    const isLinux = hostId === 'host-linux'
    const projectPath = isLinux ? '/home/alice/repo' : 'C:\\Users\\bob\\repo'
    const sessionId = isLinux ? 'sess-linux-1' : 'sess-win-1'
    const createdId = isLinux ? 'sess-linux-new' : 'sess-win-new'
    const agentStatus = {
      id: 'codex',
      name: 'Codex',
      state: 'ready',
      registered: true,
    }
    const baseSession = {
      id: sessionId,
      agentId: 'codex',
      projectPath,
      title: 'Existing remote chat',
      createdAt: 1000,
      updatedAt: 2000,
      permissionCount: 0,
      status: 'ready',
      origin: 'user',
      pinnedAt: null,
      archivedAt: null,
    }
    const createdSession = {
      ...baseSession,
      id: createdId,
      title: 'New remote chat',
      status: 'running',
      createdAt: 3000,
      updatedAt: 3000,
    }
    const projectRecord = () => ({
      name: 'repo',
      path: projectPath,
      missing: false,
      pinnedAt: isLinux ? linuxProjectPinnedAt : null,
      archivedAt: null,
    })

    const port = {
      portId,
      async request(method, params) {
        remoteCalls.push({ hostId, portId, method, params })
        switch (method) {
          case 'projects.list':
            return [projectRecord()]
          case 'projects.pin':
            linuxProjectPinnedAt = params.pinned ? 5555 : null
            return
          case 'agents.list':
            return [agentStatus]
          case 'agents.check':
            return [agentStatus]
          case 'agents.readOptions':
          case 'agents.readFirstOptions':
            return
          case 'agents.options':
            return [
              {
                agentId: 'codex',
                provisional: false,
                remembered: {},
                defaults: {
                  [isLinux ? '/home/alice/repo' : 'c:\\users\\bob\\repo']: {
                    model: 'gpt-5',
                  },
                },
                config: [
                  {
                    id: 'model',
                    name: 'Model',
                    category: 'model',
                    type: 'select',
                    value: 'gpt-4',
                    choices: [
                      { value: 'gpt-4', name: 'GPT-4' },
                      { value: 'gpt-5', name: 'GPT-5' },
                    ],
                  },
                  {
                    id: 'mode',
                    name: 'Mode',
                    category: 'mode',
                    type: 'select',
                    value: 'ask',
                    choices: [{ value: 'ask', name: 'Ask' }],
                  },
                ],
              },
            ]
          case 'sessions.list':
            return [baseSession]
          case 'sessions.create':
            return createdSession
          case 'sessions.open':
            return {
              session: {
                ...(params.sessionId === createdId ? createdSession : baseSession),
                config: [],
                queue: [],
                queuePaused: false,
                usage: null,
                sideChat: { route: 'fork', entries: [], queue: [] },
              },
              entries: [
                { kind: 'user', id: 'u1', content: [{ type: 'text', text: 'hi remote' }] },
                {
                  kind: 'tool',
                  id: 'perm-1',
                  title: 'Run shell',
                  status: 'pending',
                  toolKind: 'execute',
                  content: [],
                  locations: [],
                  permissionResult: null,
                  permission: {
                    requestId: 'req-1',
                    options: [{ id: 'allow', name: 'Allow', kind: 'allow_once' }],
                  },
                },
                {
                  kind: 'decision',
                  id: 'dec-1',
                  format: 1,
                  version: 1,
                  title: 'Pick approach',
                  context: 'Which option should we implement?',
                  compare: 'side',
                  blocking: true,
                  status: 'waiting',
                  options: [
                    {
                      id: 'opt-a',
                      label: 'Option A',
                      summary: 'Fast path',
                      then: 'Continue with A',
                      recommended: true,
                      preview: { kind: 'image', width: 640, height: 480 },
                    },
                    {
                      id: 'opt-b',
                      label: 'Option B',
                      summary: 'Alternative path',
                      then: 'Continue with B',
                      preview: { kind: 'image', width: 640, height: 480 },
                    },
                  ],
                  answer: null,
                  fallbackMarkdown: 'Pick A or B',
                  after: null,
                  at: 3200,
                },
                {
                  kind: 'device_access',
                  id: 'dev-auth-1',
                  deviceId: 'ios:123',
                  deviceName: 'Phone',
                  decision: null,
                  after: null,
                },
              ],
              older: 2,
              plan: null,
              seq: 1,
            }
          case 'media.read':
            return { kind: 'forbidden' }
          case 'files.watch':
          case 'files.unwatch':
            return
          case 'files.list':
            return {
              paths: ['README.md', 'logo.png'],
              folders: ['src'],
              ignored: [],
              ignoredFolders: [],
              externalSymlinks: [],
              truncated: false,
            }
          case 'files.read':
            return params.path === 'logo.png'
              ? {
                  kind: 'media',
                  path: params.path,
                  grant: {
                    kind: 'image',
                    mimeType: 'image/png',
                    size: 128,
                    width: 32,
                    height: 32,
                  },
                }
              : {
                  kind: 'text',
                  path: params.path,
                  text: '# Remote repo\n',
                  size: 14,
                  editable: true,
                  version: 'a'.repeat(64),
                }
          case 'git.status':
            return {
              projectPath,
              repo: { root: projectPath },
              head: { branch: 'main', oid: 'a'.repeat(40), detached: false },
              defaultBranch: 'main',
              upstream: null,
              remote: null,
              push: null,
              operation: null,
              changes: {
                staged: 0,
                unstaged: 0,
                untracked: 0,
                conflicted: 0,
                insertions: 0,
                deletions: 0,
              },
              commits: [],
              lastFetchedAt: null,
              updatedAt: 1000,
              stale: false,
            }
          case 'git.changes':
            return []
          case 'git.watch':
          case 'git.unwatch':
            return
          case 'sessions.search':
            return {
              hits: [
                {
                  sessionId: createdId,
                  entryId: 'u1',
                  role: 'user',
                  snippet: 'hi remote',
                  archived: false,
                },
              ],
              indexing: null,
            }
          case 'decisions.answer':
          case 'devices.answerAccess':
          case 'host.load.unwatch':
            return
          case 'host.load.watch':
            return {
              load: {
                at: 4200,
                cpu: { percent: 24, cores: 8 },
                memory: { used: 4_000_000_000, total: 16_000_000_000, state: 'normal' },
              },
            }
          case 'fs.roots':
            return {
              home: isLinux ? '/home/alice' : 'C:\\Users\\bob',
              sep: isLinux ? '/' : '\\',
              roots: isLinux
                ? [
                    { label: 'Home', path: '/home/alice', kind: 'home' },
                    { label: 'Bad Win', path: 'C:\\Windows', kind: 'drive' },
                  ]
                : [{ label: 'Home', path: 'C:\\Users\\bob', kind: 'home' }],
            }
          case 'fs.listDir':
            return isLinux
              ? {
                  path: params.path,
                  parent: params.path === '/home/alice' ? '/home' : null,
                  entries: [
                    {
                      name: 'new-app',
                      path: '/home/alice/new-app',
                      kind: 'dir',
                      size: 0,
                      mtimeMs: 1,
                      hidden: false,
                      readable: true,
                      writable: true,
                    },
                    {
                      name: 'secret.txt',
                      path: '/home/alice/secret.txt',
                      kind: 'file',
                      size: 10,
                      mtimeMs: 1,
                      hidden: false,
                      readable: true,
                      writable: true,
                    },
                    {
                      name: 'link-dir',
                      path: '/home/alice/link-dir',
                      kind: 'symlink',
                      targetKind: 'dir',
                      size: 0,
                      mtimeMs: 1,
                      hidden: false,
                      readable: true,
                      writable: true,
                    },
                  ],
                  truncated: false,
                }
              : {
                  path: params.path,
                  parent: null,
                  entries: [],
                  truncated: false,
                }
          case 'projects.add':
            return {
              name: 'new-app',
              path: params.path,
              missing: false,
              pinnedAt: null,
              archivedAt: null,
            }
          case 'sessions.page':
            return {
              entries: [
                { kind: 'user', id: 'u0', content: [{ type: 'text', text: 'earlier remote' }] },
              ],
              older: null,
            }
          case 'sessions.sideAsk':
            pushHubEvent({
              type: 'event',
              hostId,
              event: {
                type: 'session.patches',
                batch: {
                  sessionId: params.sessionId,
                  seq: 3,
                  patches: [
                    {
                      op: 'session.update',
                      changes: {
                        sideChat: {
                          route: 'fork',
                          entries: [
                            {
                              id: 'side-1',
                              question: params.question,
                              quote: null,
                              answer: '',
                              status: 'answering',
                              startedAt: 3100,
                            },
                          ],
                          queue: [],
                        },
                      },
                    },
                  ],
                },
              },
            })
            return { outcome: 'started' }
          case 'sessions.watch':
          case 'sessions.unwatch':
          case 'sessions.show':
          case 'sessions.cancel':
          case 'sessions.sideStop':
          case 'permissions.respond':
            return
          case 'sessions.prompt':
            return new Promise((resolve) => {
              deferredPromptResolve = resolve
            })
          default:
            throw new Error(`Unexpected remote method ${method}`)
        }
      },
    }
    portInstances.set(hostId, port)
    return port
  }

  const hub = {
    async start() {
      hubStarted += 1
    },
    list() {
      return [...hostStatuses.values()].map(makeHostRow)
    },
    client() {
      return {
        statusOf(id) {
          return hostStatuses.get(id) ?? null
        },
      }
    },
    port(hostId) {
      const status = hostStatuses.get(hostId)
      if (!status || status.connection.state !== 'online') {
        const err = new Error('raw-secret-offline-detail')
        err.name = 'PreviewError'
        err.code = 'agent_unavailable'
        throw err
      }
      return createRemotePort(hostId)
    },
    terminalPort(hostId) {
      const status = hostStatuses.get(hostId)
      if (!status || status.connection.state !== 'online') {
        const err = new Error('raw-secret-offline-detail')
        err.name = 'PreviewError'
        err.code = 'agent_unavailable'
        throw err
      }
      return {
        allowed: () => false,
        onAllowedChange: () => () => {},
        onEvent: () => () => {},
        async request(method) {
          throw new Error(`terminal port should not be called when disallowed: ${method}`)
        },
      }
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    async close() {
      hubClosed += 1
    },
  }

  function pushHubEvent(event) {
    for (const listener of [...listeners]) listener(event)
  }

  const service = new RemoteWorkspaceService(ctx, hub)

  // 1. Lazy startup: constructing RemoteWorkspaceService must not start RemoteHub.
  assert.equal(hubStarted, 0)
  assert.equal(localPortCalls.length, 0)

  // 2. UI cannot supply platform (strict unexpected_field rejection) and invalid host/offline fail closed.
  await assert.rejects(
    () =>
      service.handle(0, 1, {
        action: 'open',
        hostId: 'host-linux',
        generation: 1,
        platform: 'linux',
      }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () => service.handle(0, 2, { action: 'open', hostId: 'host-offline', generation: 1 }),
    { code: 'not_found' },
  )
  await assert.rejects(
    () => service.handle(0, 3, { action: 'open', hostId: 'host-bad-platform', generation: 1 }),
    { code: 'host_start_failed' },
  )
  assert.equal(hubStarted, 2)

  // 3. Open Linux remote workspace (works identically on Windows, macOS, and Linux clients).
  const openLinux = await service.handle(0, 4, {
    action: 'open',
    hostId: 'host-linux',
    generation: 1,
  })
  assert.equal(openLinux.action, 'open')
  assert.equal(openLinux.generation, 1)
  assert.equal(openLinux.host.name, 'Dev Linux')
  assert.equal(openLinux.host.via, 'direct')
  const linuxWsId = openLinux.workspaceId
  assert.ok(typeof linuxWsId === 'string' && linuxWsId.length > 0)

  await service.drain()
  const linuxFrames = emitted
    .filter((item) => item.data.workspaceId === linuxWsId && item.data.event === 'frame')
    .map((item) => item.data.frame)
  const catalogFrame = linuxFrames.find((f) => f.op === 'catalog')
  const agentsFrame = linuxFrames.find((f) => f.op === 'agents')
  assert.ok(catalogFrame, 'expected remote catalog frame')
  assert.equal(catalogFrame.projects[0].path, '/home/alice/repo')
  assert.equal(catalogFrame.sessions[0].projectPath, '/home/alice/repo')
  assert.ok(agentsFrame, 'expected remote agents frame')
  assert.equal(agentsFrame.agents[0].id, 'codex')
  const linuxProjectHandle = catalogFrame.projects[0].handle
  assert.ok(linuxProjectHandle)

  // 4. Cross-platform checkagent & create on Linux path `/home/alice/repo` succeed and honor Linux folder defaults.
  emitted.length = 0
  await service.handle(0, 5, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'checkagent',
      token: 10,
      project: '/home/alice/repo',
      agent: 'codex',
    },
  })
  await service.drain()
  const checkedAgent = emitted.find(
    (item) => item.data.event === 'frame' && item.data.frame.op === 'agent',
  )?.data.frame
  assert.ok(checkedAgent, 'expected agent check frame on Linux project path')
  assert.equal(checkedAgent.agent.model, 'gpt-5')

  // Create session on Linux path and verify streaming patches + cancel + permission choose.
  emitted.length = 0
  await service.handle(0, 6, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'create',
      epoch: 1,
      project: '/home/alice/repo',
      agent: 'codex',
      model: 'gpt-5',
      text: 'Hello Linux host',
    },
  })
  await service.drain()
  const createdFrame = emitted.find(
    (item) => item.data.event === 'frame' && item.data.frame.op === 'created',
  )?.data.frame
  const threadFrame = emitted.find(
    (item) => item.data.event === 'frame' && item.data.frame.op === 'thread',
  )?.data.frame
  assert.ok(createdFrame, 'expected created frame')
  assert.ok(threadFrame, 'expected initial thread snapshot')

  emitted.length = 0
  await service.handle(0, 605, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'threadmedia',
      token: 605,
      source: { kind: 'file', path: 'sample.png' },
    },
  })
  await service.drain()
  const image = emitted.find((item) => item.data.frame?.op === 'threadmedia')?.data.frame
  assert.equal(image?.result.status, 'forbidden')
  assert.equal(image.epoch, 1)
  assert.equal(image.token, 605)
  const read = remoteCalls.find((c) => c.method === 'media.read')
  assert.equal(read.hostId, 'host-linux')
  assert.equal(read.params.sessionId, 'sess-linux-new')
  assert.equal(read.params.path, 'sample.png')
  assert.equal(localPortCalls.length, 0)

  // Streaming event forwarded strictly to host-linux workspace.
  emitted.length = 0
  pushHubEvent({
    type: 'event',
    hostId: 'host-linux',
    event: {
      type: 'session.patches',
      batch: {
        sessionId: 'sess-linux-new',
        seq: 2,
        patches: [
          {
            op: 'entry.add',
            entry: {
              kind: 'agent',
              id: 'a1',
              markdown: 'Streaming from Linux',
              attachments: [],
              streaming: true,
            },
          },
        ],
      },
    },
  })
  await new Promise((r) => setTimeout(r, 30))
  const streamFrame = emitted.find(
    (item) => item.data.event === 'frame' && item.data.frame.op === 'thread',
  )?.data.frame
  assert.ok(streamFrame, 'expected streamed thread patch frame')
  assert.ok(
    streamFrame.messages.some((m) => m.kind === 'assistant' && m.text.includes('Streaming')),
  )

  // Permission approval and cancel succeed on remote host.
  const permRow = threadFrame.messages.find((m) => m.kind === 'permission')
  assert.ok(permRow, 'expected pending permission row')
  await service.handle(0, 7, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'choose',
      entry: permRow.entry,
      request: permRow.request,
      ...(permRow.binding ? { binding: permRow.binding } : {}),
      option: 'allow',
    },
  })
  await service.handle(0, 8, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: { v: 1, id: 1, op: 'cancel' },
  })
  for (const visible of [false, true]) {
    const result = await service.handle(0, 80, {
      action: 'send',
      workspaceId: linuxWsId,
      generation: 1,
      request: { v: 1, id: 0, op: 'visibility', visible },
    })
    assert.equal(result.ok, true)
  }
  await service.handle(0, 81, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: { v: 1, id: 1, op: 'page' },
  })
  emitted.length = 0
  await service.handle(0, 82, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: { v: 1, id: 1, op: 'sideask', token: 82, question: 'Explain diff' },
  })
  await service.drain()
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'sessions.sideAsk'))
  assert.ok(
    emitted.some(
      (item) =>
        item.data.event === 'frame' &&
        item.data.frame.op === 'sideack' &&
        item.data.frame.token === 82 &&
        item.data.frame.ok === true,
    ),
    'sideask must succeed and start answering before sidestop',
  )
  await service.handle(0, 83, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: { v: 1, id: 1, op: 'sidestop', token: 83 },
  })
  await service.drain()
  assert.ok(
    remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'permissions.respond'),
  )
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'sessions.cancel'))
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'sessions.page'))
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'sessions.sideStop'))
  assert.ok(
    emitted.some(
      (item) =>
        item.data.event === 'frame' &&
        item.data.frame.op === 'sideack' &&
        item.data.frame.token === 83 &&
        item.data.frame.ok === true,
    ),
    'sidestop must return ok=true when side chat is actively answering',
  )

  // Whitelisted `projects` service works with Linux remote paths via trusted hostPlatform.
  emitted.length = 0
  await service.handle(0, 9, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 20,
      data: { action: 'pin', handle: linuxProjectHandle, pinned: true },
    },
  })
  await service.drain()
  const pinReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.service === 'projects' &&
      item.data.frame.token === 20,
  )?.data.frame
  assert.ok(pinReply && !pinReply.error, 'expected projects.pin to succeed on Linux path')
  assert.equal(pinReply.data.project.pinnedAt, 5555)

  // 5. Cross-OS path isolation: Windows path must be rejected on Linux host; Linux path rejected on Windows host.
  emitted.length = 0
  await service.handle(0, 10, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 2,
      op: 'checkagent',
      token: 21,
      project: 'C:\\Windows\\System32',
      agent: 'codex',
    },
  })
  await service.drain()
  assert.ok(
    emitted.some(
      (item) =>
        item.data.event === 'frame' &&
        item.data.frame.op === 'error' &&
        item.data.frame.error === 'invalid_path',
    ),
    'Windows path must be rejected on Linux remote workspace',
  )

  // Open a second simultaneous Windows remote workspace and test Windows path + POSIX path rejection.
  const openWin = await service.handle(0, 11, {
    action: 'open',
    hostId: 'host-win',
    generation: 1,
  })
  const winWsId = openWin.workspaceId
  await service.drain()
  emitted.length = 0
  await service.handle(0, 12, {
    action: 'send',
    workspaceId: winWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'checkagent',
      token: 30,
      project: 'C:\\Users\\bob\\repo',
      agent: 'codex',
    },
  })
  await service.drain()
  assert.ok(
    emitted.some(
      (item) =>
        item.data.workspaceId === winWsId &&
        item.data.event === 'frame' &&
        item.data.frame.op === 'agent' &&
        item.data.frame.agent.model === 'gpt-5',
    ),
    'Windows path must succeed on Windows remote workspace',
  )

  emitted.length = 0
  await service.handle(0, 13, {
    action: 'send',
    workspaceId: winWsId,
    generation: 1,
    request: {
      v: 1,
      id: 2,
      op: 'checkagent',
      token: 31,
      project: '/etc/passwd',
      agent: 'codex',
    },
  })
  await service.drain()
  assert.ok(
    emitted.some(
      (item) =>
        item.data.workspaceId === winWsId &&
        item.data.event === 'frame' &&
        item.data.frame.op === 'error' &&
        item.data.frame.error === 'invalid_path',
    ),
    'POSIX path must be rejected on Windows remote workspace',
  )

  // 6. Remote protocol authorization: align with src/remote-host/server.ts (allow host-backed
  // services and ops; reject desktop-local-only services, local-disk attachments, and unknown ops).
  if (protocolHelpers.isRemoteHostMethodAllowed) {
    const { isRemoteHostMethodAllowed, ALLOWED_REMOTE_SERVICES, DESKTOP_LOCAL_SERVICES } =
      protocolHelpers
    for (const allowedMethod of [
      ['market.catalog', undefined],
      ['admin.settings', undefined],
      ['artifacts.list', undefined],
      ['bots.list', undefined],
      ['routines.list', undefined],
      ['sessions.listArchived', { limit: 100, includeDescendants: true }],
      ['sessions.search', { query: 'deploy', includeArchived: true }],
      ['plugins.slotSearch', { pluginId: 'p0123456789ab', entryId: 'issues', query: 'deploy' }],
      [
        'plugins.slotRun',
        { pluginId: 'p0123456789ab', entryId: 'issues', subject: { kind: 'result', id: 'ISS-42' } },
      ],
      ['plugins.viewData', { pluginId: 'p0123456789ab', viewId: 'issue-detail' }],
      ['devices.answerAccess', { deviceId: 'ios:123', decision: 'decline' }],
      ['host.load.watch', undefined],
      ['host.load.unwatch', undefined],
      [
        'attachments.add',
        { source: { name: 'note.txt', mimeType: 'text/plain', bytes: new ArrayBuffer(2) } },
      ],
      [
        'files.upload',
        { source: { name: 'note.txt', mimeType: 'text/plain', bytes: new ArrayBuffer(2) } },
      ],
    ]) {
      assert.equal(
        isRemoteHostMethodAllowed(allowedMethod[0], allowedMethod[1]),
        true,
        `remote host protocol must allow ${allowedMethod[0]}`,
      )
    }
    for (const forbiddenMethod of [
      ['media.open', { path: '/tmp/a.png' }],
      ['media.authorize', { path: '/tmp/a.png' }],
      ['artifacts.content', { id: 'a' }],
      ['artifacts.runtime', { id: 'a' }],
      ['attachments.add', { source: { grantId: 'g-1' } }],
      ['files.upload', { source: { grantId: 'g-1' } }],
    ]) {
      assert.equal(
        isRemoteHostMethodAllowed(forbiddenMethod[0], forbiddenMethod[1]),
        false,
        `remote host protocol must forbid ${forbiddenMethod[0]}`,
      )
    }
    assert.equal(isRemoteHostMethodAllowed('protocolBridge.ensure', undefined), true)
    for (const hostService of [
      'providerBridge',
      'market',
      'admin',
      'artifacts',
      'bots',
      'access',
      'usage',
      'inbox',
    ]) {
      assert.equal(ALLOWED_REMOTE_SERVICES.has(hostService), true)
      assert.equal(DESKTOP_LOCAL_SERVICES.has(hostService), false)
    }
    for (const localService of [
      'settings',
      'account',
      'hosts',
      'hosting',
      'remote',
      'rd',
      'ssh',
      'sharing',
      'devices',
      'linkpreview',
      'drafts',
    ]) {
      assert.equal(DESKTOP_LOCAL_SERVICES.has(localService), true)
      assert.equal(ALLOWED_REMOTE_SERVICES.has(localService), false)
    }
  }

  // Desktop-local services stay rejected; host-backed services (market/admin/artifacts/access/etc.)
  // are forwarded without artificial client-side downgrade.
  for (const forbidden of [
    'settings',
    'account',
    'drafts',
    'linkpreview',
    'hosts',
    'hosting',
    'remote',
    'rd',
    'ssh',
    'sharing',
    'devices',
  ]) {
    await assert.rejects(
      () =>
        service.handle(0, 16, {
          action: 'send',
          workspaceId: linuxWsId,
          generation: 1,
          request: {
            v: 1,
            id: 0,
            op: 'service',
            service: forbidden,
            token: 40,
            data: { action: 'get' },
          },
        }),
      { code: 'operation_restricted' },
    )
  }
  for (const hostService of ['market', 'admin', 'artifacts', 'access', 'bots', 'usage', 'inbox']) {
    const res = await service.handle(0, 1601, {
      action: 'send',
      workspaceId: linuxWsId,
      generation: 1,
      request: {
        v: 1,
        id: 0,
        op: 'service',
        service: hostService,
        token: 41,
        data: { action: 'list' },
      },
    })
    assert.deepEqual(res, { action: 'send', ok: true })
  }
  await service.drain()

  // Remote host load watch/unwatch and live host.load event forwarding.
  emitted.length = 0
  const watchedLoad = await service.handle(0, 1602, {
    action: 'loadWatch',
    workspaceId: linuxWsId,
    generation: 1,
  })
  assert.equal(watchedLoad.action, 'loadWatch')
  assert.equal(watchedLoad.load.cpu.percent, 24)
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'host.load.watch'))
  for (const listener of listeners) {
    listener({
      type: 'event',
      hostId: 'host-linux',
      event: {
        type: 'host.load',
        load: {
          at: 6200,
          cpu: { percent: 31, cores: 8 },
          memory: { used: 4_100_000_000, total: 16_000_000_000, state: 'normal' },
        },
      },
    })
  }
  const loadEvent = emitted.find((item) => item.data.event === 'hostLoad')
  assert.equal(loadEvent?.data.workspaceId, linuxWsId)
  assert.equal(loadEvent?.data.load.cpu.percent, 31)
  const unwatchedLoad = await service.handle(0, 1603, {
    action: 'loadUnwatch',
    workspaceId: linuxWsId,
    generation: 1,
  })
  assert.deepEqual(unwatchedLoad, { action: 'loadUnwatch', ok: true })
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'host.load.unwatch'))

  // Remote terminal is explicitly denied when host permission is off (never falls back locally).
  emitted.length = 0
  await service.handle(0, 160, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'terminal',
      token: 160,
      data: { action: 'list', project: '/home/alice/repo' },
    },
  })
  await service.drain()
  const deniedTerminalReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.service === 'terminal' &&
      item.data.frame.token === 160,
  )?.data.frame
  assert.equal(
    deniedTerminalReply?.error,
    'operation_restricted',
    'remote terminal must fail closed with operation_restricted when host permission is off',
  )
  assert.equal(localPortCalls.length, 0)

  // 6b. Remote files, git, review (in-session only), search (conversations only), and remote folder picker.
  // Files: list + read text succeed via remote port; image preview returns unavailable (no local disk read).
  emitted.length = 0
  await service.handle(0, 161, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'files',
      token: 161,
      data: { action: 'list', project: '/home/alice/repo' },
    },
  })
  await service.handle(0, 162, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'files',
      token: 162,
      data: { action: 'read', project: '/home/alice/repo', path: 'README.md' },
    },
  })
  await service.handle(0, 163, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'files',
      token: 163,
      data: { action: 'preview', project: '/home/alice/repo', path: 'logo.png' },
    },
  })
  await service.drain()
  const filesListReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 161,
  )?.data.frame
  const filesReadReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 162,
  )?.data.frame
  const filesPreviewReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 163,
  )?.data.frame
  assert.ok(filesListReply && !filesListReply.error, 'remote files.list should succeed')
  assert.ok(filesListReply.data.paths.includes('README.md'))
  assert.ok(filesReadReply && !filesReadReply.error, 'remote files.read should succeed')
  assert.equal(filesReadReply.data.text, '# Remote repo\n')
  assert.ok(filesPreviewReply && !filesPreviewReply.error)
  assert.equal(
    filesPreviewReply.data.kind,
    'media',
    'remote FilesService must never read local disk bytes for inline image preview',
  )
  assert.equal(filesPreviewReply.data.reason, 'unsupported')
  assert.equal(filesPreviewReply.data.data, undefined)

  // Git: status succeeds through remote port; unbound/unauthorized path fails cleanly.
  emitted.length = 0
  await service.handle(0, 164, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'git',
      token: 164,
      data: { action: 'status', project: '/home/alice/repo' },
    },
  })
  await service.handle(0, 165, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'git',
      token: 165,
      data: { action: 'status', project: '/etc/shadow' },
    },
  })
  await service.drain()
  const gitOk = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 164,
  )?.data.frame
  const gitDenied = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 165,
  )?.data.frame
  assert.ok(gitOk && !gitOk.error, 'remote git.status should succeed for bound workspace')
  assert.equal(gitOk.data.kind, 'repo')
  assert.equal(gitOk.data.branch, 'main')
  assert.ok(gitDenied && gitDenied.error, 'git.status for unauthorized path must fail')

  // Search: conversation search succeeds; resources action is restricted.
  emitted.length = 0
  await service.handle(0, 166, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'search',
      token: 166,
      data: { action: 'search', query: 'remote' },
    },
  })
  const resourceSearchSend = await service.handle(0, 167, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'search',
      token: 167,
      data: { action: 'resources', kinds: ['tasks'] },
    },
  })
  assert.deepEqual(resourceSearchSend, { action: 'send', ok: true })
  await service.drain()
  const searchReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 166,
  )?.data.frame
  assert.ok(searchReply && !searchReply.error, 'remote conversation search should succeed')
  assert.equal(searchReply.data.hits.length, 1)

  // Review: both in-session decisions and device_access requests forward to the remote host so
  // server-side authorization decides instead of a hardcoded client-side blocklist.
  const decisionRow = threadFrame.messages.find(
    (m) => m.kind === 'tool' && m.info?.review?.kind === 'decision',
  )
  const deviceRow = threadFrame.messages.find(
    (m) => m.kind === 'tool' && m.info?.review?.kind === 'device_access',
  )
  assert.ok(decisionRow?.anchor && decisionRow.info.review.digest)
  assert.ok(deviceRow?.anchor && deviceRow.info.review.digest)
  emitted.length = 0
  await service.handle(0, 168, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'review',
      token: 168,
      data: {
        action: 'decide',
        anchor: decisionRow.anchor,
        digest: decisionRow.info.review.digest,
        decision: 'pick',
        optionId: 'opt-a',
      },
    },
  })
  await service.handle(0, 169, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 1,
      op: 'service',
      service: 'review',
      token: 169,
      data: {
        action: 'decide',
        anchor: deviceRow.anchor,
        digest: deviceRow.info.review.digest,
        decision: 'decline',
      },
    },
  })
  await service.drain()
  const reviewOk = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 168,
  )?.data.frame
  const deviceReviewOk = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 169,
  )?.data.frame
  assert.ok(reviewOk && !reviewOk.error, 'in-session decision review should succeed')
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'decisions.answer'))
  assert.ok(
    deviceReviewOk && !deviceReviewOk.error,
    'device_access review should forward to remote host authorization',
  )
  assert.ok(
    remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'devices.answerAccess'),
  )

  // Remote folder browse/choose via projects service: directories only, issued handles only.
  emitted.length = 0
  await service.handle(0, 170, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 170,
      data: { action: 'browseRoots' },
    },
  })
  await service.drain()
  const rootsReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 170,
  )?.data.frame
  assert.ok(rootsReply && !rootsReply.error)
  assert.equal(
    rootsReply.data.roots.length,
    1,
    'cross-OS Windows root must be filtered out on Linux',
  )
  assert.equal(rootsReply.data.roots[0].path, '/home/alice')
  const homeHandle = rootsReply.data.homeHandle
  assert.ok(homeHandle)

  emitted.length = 0
  await service.handle(0, 171, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 171,
      data: { action: 'browseDir', handle: homeHandle },
    },
  })
  await service.handle(0, 172, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 172,
      data: { action: 'chooseFolder', handle: 'forged-arbitrary-handle' },
    },
  })
  await service.drain()
  const dirReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 171,
  )?.data.frame
  const forgedReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 172,
  )?.data.frame
  assert.ok(dirReply && !dirReply.error)
  assert.deepEqual(
    dirReply.data.entries.map((e) => e.name),
    ['new-app'],
    'browseDir must return only readable directories (no files or symlinks)',
  )
  assert.equal(forgedReply?.error, 'project_unavailable')

  emitted.length = 0
  const newAppHandle = dirReply.data.entries[0].handle
  await service.handle(0, 173, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 173,
      data: { action: 'chooseFolder', handle: newAppHandle },
    },
  })
  await service.drain()
  const chosenReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 173,
  )?.data.frame
  assert.ok(chosenReply && !chosenReply.error)
  assert.equal(chosenReply.data.project.path, '/home/alice/new-app')
  assert.ok(remoteCalls.some((c) => c.hostId === 'host-linux' && c.method === 'projects.add'))

  // browsePath navigates directly by typed remote absolute path and rejects invalid/relative paths.
  emitted.length = 0
  await service.handle(0, 174, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 174,
      data: { action: 'browsePath', path: 'relative/path' },
    },
  })
  await service.handle(0, 175, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 175,
      data: { action: 'browsePath', path: '/home/alice' },
    },
  })
  await service.drain()
  const badPathReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 174,
  )?.data.frame
  const okPathReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.token === 175,
  )?.data.frame
  assert.equal(badPathReply?.error, 'invalid_request')
  assert.ok(okPathReply && !okPathReply.error)
  assert.equal(okPathReply.data.action, 'browseDir')
  assert.equal(okPathReply.data.current.path, '/home/alice')
  assert.deepEqual(
    okPathReply.data.entries.map((e) => e.name),
    ['new-app'],
  )

  // Local LiveClient (remote=false) must reject remote browse actions.
  const localFrames = []
  const localClient = new LiveClient(
    {
      async request(method) {
        throw new Error(`local browse should not call ${method}`)
      },
    },
    (f) => localFrames.push(f),
  )
  localClient.processLine(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'service',
      service: 'projects',
      token: 90,
      data: { action: 'browseRoots' },
    }),
  )
  await localClient.drain()
  assert.equal(localFrames[0].op, 'service')
  assert.equal(localFrames[0].error, 'operation_restricted')
  await localClient.close()
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'send',
        workspaceId: linuxWsId,
        generation: 1,
        request: { v: 1, id: 0, op: 'watch' },
      }),
    { code: 'unsupported_op' },
  )

  // Direct LiveClient(remote=true) protocol check: remote addproject & host services forward
  // without touching local disk; desktop-local services & ungranted terminal stay restricted.
  const directFrames = []
  const directCalls = []
  const directClient = new LiveClient(
    {
      async request(method, params) {
        directCalls.push([method, params])
        if (method === 'projects.add') {
          return {
            name: 'a',
            path: params.path,
            missing: false,
            pinnedAt: null,
            archivedAt: null,
          }
        }
        throw new Error(`unexpected direct remote call ${method}`)
      },
    },
    (f) => directFrames.push(f),
    undefined,
    'linux',
    true,
  )
  directClient.processLine(JSON.stringify({ v: 1, id: 0, op: 'addproject', path: '/home/a' }))
  directClient.processLine(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'service',
      service: 'settings',
      token: 1,
      data: { action: 'get' },
    }),
  )
  directClient.processLine(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'service',
      service: 'terminal',
      token: 3,
      data: { action: 'list', project: '/home/a' },
    }),
  )
  await directClient.drain()
  assert.ok(
    directCalls.some(([m, p]) => m === 'projects.add' && p?.path === '/home/a'),
    'remote addproject must forward to projects.add without local disk stat/realpath',
  )
  assert.ok(
    directFrames.some((f) => f.op === 'project' && f.project?.path === '/home/a'),
    'remote addproject must emit added project frame',
  )
  assert.equal(
    directFrames.find((f) => f.op === 'service' && f.service === 'settings')?.error,
    'operation_restricted',
  )
  assert.equal(
    directFrames.find((f) => f.op === 'service' && f.service === 'terminal')?.error,
    'operation_restricted',
  )
  await directClient.close()

  // Fenced remoteAdmin adapter helper check (for upcoming remoteAdmin marketplace wiring).
  if (protocolHelpers.createRemoteMarketAdmin) {
    let slotOpen = true
    const adminCalls = []
    const adapter = protocolHelpers.createRemoteMarketAdmin(
      {
        marketAdminPort: (hostId) => ({
          getSettings: async () => {
            adminCalls.push(['getSettings', hostId])
            return { marketplace: { mcp: [] } }
          },
          updateSettings: async (patch) => {
            adminCalls.push(['updateSettings', hostId, patch])
            return { marketplace: { mcp: [] } }
          },
          setKeys: async (patch) => {
            adminCalls.push(['setKeys', hostId, patch])
            return { keys: {} }
          },
        }),
      },
      'host-linux',
      () => slotOpen,
    )
    assert.ok(adapter)
    await adapter.getSettings()
    await adapter.updateSettings({ marketplace: {} })
    await adapter.setKeys({ serverId: 's1', values: {} })
    assert.equal(adminCalls.length, 3)
    slotOpen = false
    await assert.rejects(() => adapter.getSettings(), { code: 'session_closed' })
    await assert.rejects(() => adapter.updateSettings({ marketplace: {} }), {
      code: 'session_closed',
    })
    await assert.rejects(() => adapter.setKeys({ serverId: 's1', values: {} }), {
      code: 'session_closed',
    })
  }

  // 7. Generation fencing, no tail frames on disconnect/resync, and no replay of unconfirmed prompts.
  // Start an in-flight unconfirmed prompt on linuxWsId.
  emitted.length = 0
  await service.handle(0, 18, {
    action: 'send',
    workspaceId: linuxWsId,
    generation: 1,
    request: { v: 1, id: 1, op: 'prompt', text: 'unconfirmed prompt' },
  })
  await new Promise((r) => setTimeout(r, 15))
  const promptCallsBefore = remoteCalls.filter(
    (c) => c.hostId === 'host-linux' && c.method === 'sessions.prompt',
  ).length
  assert.equal(promptCallsBefore, 1)

  // Hub disconnects host-linux -> exactly one 'closed' event, then ZERO tail frames even when deferred RPC resolves!
  pushHubEvent({ type: 'closed', hostId: 'host-linux' })
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].data, {
    event: 'closed',
    workspaceId: linuxWsId,
    generation: 1,
    reason: 'host_disconnected',
  })
  // Late completion of the in-flight prompt and late hub event must emit ZERO tail frames!
  deferredPromptResolve?.()
  pushHubEvent({
    type: 'event',
    hostId: 'host-linux',
    event: { type: 'session.removed', sessionId: 'sess-linux-new' },
  })
  await service.drain()
  assert.equal(emitted.length, 1, 'no tail frames allowed after disconnect')

  // Stale generation open and send are rejected.
  await assert.rejects(
    () => service.handle(0, 19, { action: 'open', hostId: 'host-linux', generation: 1 }),
    { code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'send',
        workspaceId: linuxWsId,
        generation: 1,
        request: { v: 1, id: 1, op: 'cancel' },
      }),
    { code: 'session_closed' },
  )

  // Reconnect with generation 2 opens a brand new port and never replays the unconfirmed prompt.
  const firstPortId = portInstances.get('host-linux').portId
  emitted.length = 0
  const reopenLinux = await service.handle(0, 21, {
    action: 'open',
    hostId: 'host-linux',
    generation: 2,
  })
  await service.drain()
  const secondPortId = portInstances.get('host-linux').portId
  assert.notEqual(secondPortId, firstPortId, 'reconnect must never reuse old generation port')
  assert.equal(
    remoteCalls.filter((c) => c.hostId === 'host-linux' && c.method === 'sessions.prompt').length,
    1,
    'reconnect must never replay unconfirmed prompt',
  )

  // Stale close with old generation cannot close generation 2.
  const staleClose = await service.handle(0, 22, {
    action: 'close',
    workspaceId: reopenLinux.workspaceId,
    generation: 1,
  })
  assert.deepEqual(staleClose, { action: 'close', closed: false })

  // Hub resync invalidates generation 2 cleanly with one resync event and zero tail frames.
  emitted.length = 0
  pushHubEvent({ type: 'resync', hostId: 'host-linux' })
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].data, {
    event: 'resync',
    workspaceId: reopenLinux.workspaceId,
    generation: 2,
    reason: 'host_resync',
  })

  // 8. Close service: releases remaining windows, unsubscribes hub, never closes shared hub.
  emitted.length = 0
  await service.close()
  assert.equal(hubClosed, 0, 'RemoteWorkspaceService must not close the shared RemoteHub')
  assert.equal(listeners.size, 0, 'hub listener must be unsubscribed on close')
  assert.equal(localPortCalls.length, 0, 'local ctx.port must never be touched')
  await assert.rejects(
    () => service.handle(0, 23, { action: 'open', hostId: 'host-linux', generation: 3 }),
    { code: 'operation_restricted' },
  )
}

export async function verifyRemoteCloseLifecycle(RemoteWorkspaceService) {
  const calls = []
  const localCalls = []
  const emitted = []
  const cleanupErrors = []
  const listeners = new Set()
  let hostOnline = true
  let nextPortId = 1
  let blockFilesUnwatch = null
  let failFilesUnwatch = false
  let hangFilesUnwatch = false
  let onCall = null

  const hostStatus = () => ({
    id: 'host-linux',
    name: 'Dev Linux',
    platform: 'linux',
    version: '1.0.0',
    connection: { state: hostOnline ? 'online' : 'offline', via: 'direct' },
  })
  const projectPath = '/home/alice/repo'
  const sessionSummary = {
    id: 'sess-watch-1',
    agentId: 'codex',
    projectPath,
    title: 'Watched session',
    createdAt: 1000,
    updatedAt: 2000,
    permissionCount: 0,
    status: 'ready',
    origin: 'user',
    pinnedAt: null,
    archivedAt: null,
  }

  const hub = {
    async start() {},
    list() {
      const s = hostStatus()
      return [
        {
          id: s.id,
          name: s.name,
          platform: s.platform,
          online: s.connection.state === 'online',
          state: s.connection.state,
          version: s.version,
          via: s.connection.via,
        },
      ]
    },
    client() {
      return {
        statusOf(id) {
          return id === 'host-linux' ? hostStatus() : null
        },
      }
    },
    port(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) throw new Error('offline')
      const portId = nextPortId++
      return {
        async request(method, params) {
          calls.push({ portId, method, params })
          onCall?.({ portId, method, params })
          switch (method) {
            case 'projects.list':
              return [
                {
                  name: 'repo',
                  path: projectPath,
                  missing: false,
                  pinnedAt: null,
                  archivedAt: null,
                },
              ]
            case 'sessions.list':
              return [sessionSummary]
            case 'agents.list':
              return [
                {
                  id: 'codex',
                  name: 'Codex',
                  availability: 'ready',
                  capabilities: { models: true, modes: true },
                },
              ]
            case 'sessions.open':
              return {
                session: {
                  ...sessionSummary,
                  config: [],
                  queue: [],
                  queuePaused: false,
                  usage: null,
                  sideChat: { route: 'fork', entries: [], queue: [] },
                },
                entries: [],
                older: null,
                plan: null,
                seq: 1,
              }
            case 'files.list':
              return {
                paths: ['README.md'],
                folders: [],
                ignored: [],
                ignoredFolders: [],
                externalSymlinks: [],
                truncated: false,
              }
            case 'git.status':
              return {
                projectPath,
                repo: { root: projectPath },
                head: { branch: 'main', oid: 'a'.repeat(40), detached: false },
                defaultBranch: 'main',
                upstream: null,
                remote: null,
                push: null,
                operation: null,
                changes: {
                  staged: 0,
                  unstaged: 0,
                  untracked: 0,
                  conflicted: 0,
                  insertions: 0,
                  deletions: 0,
                },
                commits: [],
                lastFetchedAt: null,
                updatedAt: 1000,
                stale: false,
              }
            case 'git.changes':
              return []
            case 'files.unwatch':
              if (hangFilesUnwatch) return new Promise(() => {})
              if (failFilesUnwatch) throw new Error('unwatch failed')
              if (blockFilesUnwatch) {
                await blockFilesUnwatch
                blockFilesUnwatch = null
              }
              return
            case 'sessions.watch':
            case 'sessions.unwatch':
            case 'sessions.show':
            case 'files.watch':
            case 'git.unwatch':
              return
            default:
              throw new Error(`Unexpected method ${method}`)
          }
        },
      }
    },
    terminalPort(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) throw new Error('offline')
      return {
        allowed: () => false,
        onAllowedChange: () => () => {},
        onEvent: () => () => {},
        async request(method) {
          throw new Error(`unexpected terminal request: ${method}`)
        },
      }
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    async close() {},
  }

  const ctx = {
    port: {
      async request(method, params) {
        localCalls.push({ method, params })
        throw new Error(`local port forbidden: ${method}`)
      },
    },
    emit(id, data) {
      emitted.push({ id, data })
    },
  }

  const service = new RemoteWorkspaceService(ctx, hub, {
    cleanupTimeoutMs: 80,
    onCleanupError: (code) => cleanupErrors.push(code),
  })

  const openAndWatch = async (generation) => {
    const startIdx = calls.length
    const opened = await service.handle(0, generation * 10, {
      action: 'open',
      hostId: 'host-linux',
      generation,
    })
    await service.drain()
    await service.handle(0, generation * 10 + 1, {
      action: 'send',
      workspaceId: opened.workspaceId,
      generation,
      request: { v: 1, id: 1, op: 'open', epoch: 1, session: 'sess-watch-1' },
    })
    await service.handle(0, generation * 10 + 2, {
      action: 'send',
      workspaceId: opened.workspaceId,
      generation,
      request: {
        v: 1,
        id: 1,
        op: 'service',
        service: 'files',
        token: 1,
        data: { action: 'list', project: projectPath },
      },
    })
    await service.handle(0, generation * 10 + 3, {
      action: 'send',
      workspaceId: opened.workspaceId,
      generation,
      request: {
        v: 1,
        id: 1,
        op: 'service',
        service: 'git',
        token: 2,
        data: { action: 'status', project: projectPath },
      },
    })
    await service.drain()
    const setupCalls = calls.slice(startIdx)
    assert.ok(
      setupCalls.some(
        (c) => c.method === 'sessions.watch' && c.params?.sessionId === 'sess-watch-1',
      ),
      'openAndWatch must establish real sessions.watch',
    )
    assert.ok(
      setupCalls.some((c) => c.method === 'files.watch' && c.params?.projectPath === projectPath),
      'openAndWatch must establish real files.watch',
    )
    assert.ok(
      setupCalls.some((c) => c.method === 'git.status' && c.params?.projectPath === projectPath),
      'openAndWatch must establish real git watch',
    )
    assert.ok(
      setupCalls.some(
        (c) =>
          c.method === 'sessions.show' &&
          Array.isArray(c.params?.sessionIds) &&
          c.params.sessionIds.includes('sess-watch-1'),
      ),
      'openAndWatch must establish non-empty sessions.show',
    )
    return opened
  }

  // 1. Watch -> active close (held on files.unwatch) -> concurrent reopen waits for gen 1 cleanup.
  const ws1 = await openAndWatch(1)
  let releaseUnwatch
  blockFilesUnwatch = new Promise((resolve) => {
    releaseUnwatch = resolve
  })
  calls.length = 0
  emitted.length = 0

  const hasAllGen1Cleanups = () =>
    calls.some((c) => c.portId === 1 && c.method === 'sessions.unwatch') &&
    calls.some((c) => c.portId === 1 && c.method === 'files.unwatch') &&
    calls.some((c) => c.portId === 1 && c.method === 'git.unwatch') &&
    calls.some(
      (c) =>
        c.portId === 1 &&
        c.method === 'sessions.show' &&
        Array.isArray(c.params?.sessionIds) &&
        c.params.sessionIds.length === 0 &&
        c.params.focused === false,
    )
  const cleanupObserved = new Promise((resolve, reject) => {
    const guard = setTimeout(() => {
      onCall = null
      reject(new Error('timed out waiting for gen 1 cleanup RPCs'))
    }, 2_000)
    onCall = () => {
      if (hasAllGen1Cleanups()) {
        clearTimeout(guard)
        onCall = null
        resolve()
      }
    }
  })

  const closePromise = service.handle(0, 100, {
    action: 'close',
    workspaceId: ws1.workspaceId,
    generation: 1,
  })
  const reopenPromise = service.handle(0, 101, {
    action: 'open',
    hostId: 'host-linux',
    generation: 2,
  })
  // Ordinary requests on gen 1 are fenced immediately during closing.
  await assert.rejects(
    () =>
      service.handle(0, 102, {
        action: 'send',
        workspaceId: ws1.workspaceId,
        generation: 1,
        request: { v: 1, id: 1, op: 'cancel' },
      }),
    { code: 'session_closed' },
  )
  await cleanupObserved
  // All cleanup RPCs go exclusively over gen 1's original port (portId === 1); gen 2 has not started!
  assert.ok(
    calls.every((c) => c.portId === 1),
    'new generation must not start before old generation cleanup finishes',
  )
  assert.ok(calls.some((c) => c.portId === 1 && c.method === 'sessions.unwatch'))
  assert.ok(calls.some((c) => c.portId === 1 && c.method === 'files.unwatch'))
  assert.ok(calls.some((c) => c.portId === 1 && c.method === 'git.unwatch'))
  assert.ok(
    calls.some(
      (c) =>
        c.portId === 1 &&
        c.method === 'sessions.show' &&
        Array.isArray(c.params?.sessionIds) &&
        c.params.sessionIds.length === 0 &&
        c.params.focused === false,
    ),
    'active close must clear sessions.show on the original generation port',
  )
  assert.equal(emitted.length, 0, 'zero tail frames allowed during cleanup')

  releaseUnwatch()
  const closeResult = await closePromise
  const ws2 = await reopenPromise
  await service.drain()
  assert.deepEqual(closeResult, { action: 'close', closed: true })
  assert.equal(ws2.generation, 2)
  assert.ok(
    calls.some((c) => c.portId === 2 && c.method === 'projects.list'),
    'gen 2 should start on a fresh port after gen 1 cleanup completes',
  )

  // 2. Active close surfaces cleanup_failed when remote unwatch fails while host is online.
  await service.handle(0, 103, {
    action: 'send',
    workspaceId: ws2.workspaceId,
    generation: 2,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'files',
      token: 3,
      data: { action: 'list', project: projectPath },
    },
  })
  await service.drain()
  failFilesUnwatch = true
  await assert.rejects(
    () =>
      service.handle(0, 104, {
        action: 'close',
        workspaceId: ws2.workspaceId,
        generation: 2,
      }),
    { code: 'cleanup_failed' },
  )
  failFilesUnwatch = false

  // 3. Bounded cleanup timeout: a hanging unwatch never blocks indefinitely.
  const ws3 = await openAndWatch(3)
  hangFilesUnwatch = true
  const startedAt = Date.now()
  await assert.rejects(
    () =>
      service.handle(0, 105, {
        action: 'close',
        workspaceId: ws3.workspaceId,
        generation: 3,
      }),
    { code: 'cleanup_failed' },
  )
  assert.ok(Date.now() - startedAt < 3000, 'cleanup timeout must stay bounded')
  hangFilesUnwatch = false

  // 4. Passive resync cleanup failure logs safe code instead of throwing unhandled rejection.
  await openAndWatch(4)
  failFilesUnwatch = true
  cleanupErrors.length = 0
  for (const listener of listeners) listener({ type: 'resync', hostId: 'host-linux' })
  await service.drain()
  assert.deepEqual(cleanupErrors, ['cleanup_failed'])
  failFilesUnwatch = false

  // 5. Host disconnect sends zero unwatch/show RPCs and never falls back to local port.
  await openAndWatch(5)
  calls.length = 0
  hostOnline = false
  for (const listener of listeners) listener({ type: 'closed', hostId: 'host-linux' })
  await service.drain()
  assert.equal(calls.length, 0, 'disconnected teardown must not send unwatch/show RPCs')
  assert.equal(localCalls.length, 0, 'never fall back to local port')

  await service.close()
}

export async function verifyRemoteTerminalWiring(RemoteWorkspaceService) {
  const hostCalls = []
  const terminalCalls = []
  const localCalls = []
  const emitted = []
  const hubListeners = new Set()
  const projectPath = '/home/alice/repo'
  let hostOnline = true
  let terminalAllowed = false
  let rejectTerminalPort = false
  let nextPortId = 1
  const activeEventListeners = new Map()
  const activeAllowedListeners = new Map()

  const hostStatus = () => ({
    id: 'host-linux',
    name: 'Dev Linux',
    platform: 'linux',
    version: '1.0.0',
    connection: {
      state: hostOnline ? 'online' : 'offline',
      via: 'direct',
      terminal: terminalAllowed,
    },
  })

  const hub = {
    async start() {},
    list() {
      const s = hostStatus()
      return [
        {
          id: s.id,
          name: s.name,
          platform: s.platform,
          online: s.connection.state === 'online',
          state: s.connection.state,
          version: s.version,
          via: s.connection.via,
        },
      ]
    },
    client() {
      return {
        statusOf(id) {
          return id === 'host-linux' ? hostStatus() : null
        },
      }
    },
    port(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) throw new Error('offline')
      const portId = nextPortId++
      return {
        async request(method, params) {
          hostCalls.push({ portId, method, params })
          switch (method) {
            case 'projects.list':
              return [
                {
                  name: 'repo',
                  path: projectPath,
                  missing: false,
                  pinnedAt: null,
                  archivedAt: null,
                },
              ]
            case 'sessions.list':
              return []
            case 'agents.list':
              return []
            default:
              throw new Error(`unexpected host method: ${method}`)
          }
        },
      }
    },
    terminalPort(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) throw new Error('offline')
      if (rejectTerminalPort) {
        throw new PreviewError('operation_restricted')
      }
      const portId = nextPortId - 1
      const eventListeners = new Set()
      const allowedListeners = new Set()
      activeEventListeners.set(portId, eventListeners)
      activeAllowedListeners.set(portId, allowedListeners)
      return {
        allowed: () => hostOnline && terminalAllowed,
        onEvent(listener) {
          eventListeners.add(listener)
          return () => eventListeners.delete(listener)
        },
        onAllowedChange(listener) {
          allowedListeners.add(listener)
          return () => allowedListeners.delete(listener)
        },
        async request(method, params) {
          terminalCalls.push({ portId, method, params })
          switch (method) {
            case 'terminals.list':
              return []
            case 'terminals.create':
              return {
                id: `term-${portId}`,
                projectPath: params.projectPath,
                sessionId: params.sessionId ?? null,
                shell: 'bash',
                title: 'bash',
                name: null,
                namedBy: null,
                busy: false,
                exitCode: null,
                createdAt: 1000,
                owner: null,
                agentAllowed: false,
                control: { kind: 'idle' },
                waiting: null,
              }
            case 'terminals.attach':
              return { replay: '' }
            case 'terminals.detach':
            case 'terminals.input':
            case 'terminals.resize':
            case 'terminals.ack':
              return
            case 'terminals.kill':
              throw new Error('close cleanup must never kill live remote terminals')
            default:
              throw new Error(`unexpected terminal method: ${method}`)
          }
        },
      }
    },
    subscribe(listener) {
      hubListeners.add(listener)
      return () => hubListeners.delete(listener)
    },
    async close() {},
  }

  const ctx = {
    port: {
      async request(method, params) {
        localCalls.push({ method, params })
        throw new Error(`local port forbidden: ${method}`)
      },
    },
    emit(id, data) {
      emitted.push({ id, data })
    },
  }

  const service = new RemoteWorkspaceService(ctx, hub, { cleanupTimeoutMs: 80 })
  let PreviewError
  try {
    await service.handle(0, 0, { action: 'unsupported' })
  } catch (error) {
    PreviewError = error.constructor
  }
  assert.equal(typeof PreviewError, 'function')

  // 1. Fake hub rejecting terminalPort fails closed (never falls back to local TerminalService).
  rejectTerminalPort = true
  await assert.rejects(
    () => service.handle(0, 1, { action: 'open', hostId: 'host-linux', generation: 1 }),
    { code: 'operation_restricted' },
  )
  rejectTerminalPort = false

  // 2. Open with terminal permission disabled: explicit terminal request returns operation_restricted.
  const ws1 = await service.handle(0, 2, { action: 'open', hostId: 'host-linux', generation: 2 })
  const ws1PortId = nextPortId - 1
  await service.drain()
  emitted.length = 0
  await service.handle(0, 3, {
    action: 'send',
    workspaceId: ws1.workspaceId,
    generation: 2,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'terminal',
      token: 10,
      data: { action: 'list', project: projectPath },
    },
  })
  await service.drain()
  const deniedReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.service === 'terminal' &&
      item.data.frame.token === 10,
  )?.data.frame
  assert.equal(deniedReply?.error, 'operation_restricted')
  assert.equal(terminalCalls.length, 0, 'disallowed terminal must send zero terminal RPCs')
  assert.equal(localCalls.length, 0)

  // 3. Grant permission -> explicit list/create routes strictly over gen 2's dedicated terminalPort.
  terminalAllowed = true
  for (const listener of activeAllowedListeners.get(ws1PortId) ?? []) listener(true)
  emitted.length = 0
  await service.handle(0, 4, {
    action: 'send',
    workspaceId: ws1.workspaceId,
    generation: 2,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'terminal',
      token: 11,
      data: { action: 'create', project: projectPath, cols: 80, rows: 24 },
    },
  })
  await service.drain()
  const createReply = emitted.find(
    (item) =>
      item.data.event === 'frame' &&
      item.data.frame.op === 'service' &&
      item.data.frame.service === 'terminal' &&
      item.data.frame.token === 11,
  )?.data.frame
  assert.equal(
    createReply?.error,
    undefined,
    `allowed remote terminal create should succeed (got ${createReply?.error})`,
  )
  assert.ok(terminalCalls.some((c) => c.portId === ws1PortId && c.method === 'terminals.create'))
  assert.ok(
    !hostCalls.some((c) => c.method.startsWith('terminals.')),
    'ordinary HostMethod port must never carry terminal RPCs',
  )
  assert.equal(localCalls.length, 0)

  // 4. Close unsubscribes terminal listeners synchronously (zero tail events), never kills, and isolates gen 3.
  emitted.length = 0
  await service.handle(0, 5, {
    action: 'close',
    workspaceId: ws1.workspaceId,
    generation: 2,
  })
  assert.equal(
    activeEventListeners.get(ws1PortId)?.size ?? 0,
    0,
    'close must unsubscribe terminal onEvent listeners',
  )
  assert.equal(
    activeAllowedListeners.get(ws1PortId)?.size ?? 0,
    0,
    'close must unsubscribe terminal onAllowedChange listeners',
  )
  assert.ok(
    terminalCalls.some(
      (c) =>
        c.portId === ws1PortId &&
        c.method === 'terminals.detach' &&
        c.params?.id === `term-${ws1PortId}`,
    ),
    'active close must detach live remote terminal on the original generation port',
  )
  assert.ok(
    !terminalCalls.some((c) => c.method === 'terminals.kill'),
    'close cleanup must never kill live remote terminals',
  )
  assert.equal(emitted.length, 0, 'zero tail terminal frames after close')

  // 5. Reopen gen 3 gets a fresh terminalPort; disconnect sends zero terminal RPCs and unsubscribes.
  const ws2 = await service.handle(0, 6, { action: 'open', hostId: 'host-linux', generation: 3 })
  const ws2PortId = nextPortId - 1
  await service.drain()
  terminalCalls.length = 0
  await service.handle(0, 7, {
    action: 'send',
    workspaceId: ws2.workspaceId,
    generation: 3,
    request: {
      v: 1,
      id: 0,
      op: 'service',
      service: 'terminal',
      token: 12,
      data: { action: 'list', project: projectPath },
    },
  })
  await service.drain()
  assert.ok(terminalCalls.every((c) => c.portId === ws2PortId))

  terminalCalls.length = 0
  hostOnline = false
  for (const listener of hubListeners) listener({ type: 'closed', hostId: 'host-linux' })
  await service.drain()
  assert.equal(terminalCalls.length, 0, 'disconnect must send zero terminal cleanup RPCs')
  assert.equal(activeEventListeners.get(ws2PortId)?.size ?? 0, 0)
  assert.equal(activeAllowedListeners.get(ws2PortId)?.size ?? 0, 0)
  assert.equal(localCalls.length, 0)

  await service.close()
}

async function verifyRemoteTunnelsWiring(RemoteWorkspaceService) {
  const localCalls = []
  const servers = []
  let nextLocalPort = 43000
  let streamSeq = 0
  const hostOnline = true
  const remoteSettings = {
    remote: { allowUserForwards: true, allowLanForwards: false },
  }

  const fakeListenLoopback = async (onConn) => {
    const port = nextLocalPort++
    let closed = false
    const server = {
      address: () => ({ address: '127.0.0.1', family: 'IPv4', port }),
      close: (cb) => {
        closed = true
        cb?.()
      },
      on: () => server,
      once: () => server,
      off: () => server,
      removeListener: () => server,
      emit: () => false,
      triggerConn: onConn,
      isClosed: () => closed,
    }
    servers.push(server)
    return { server, port }
  }

  const hubListeners = new Set()
  const hub = {
    async start() {},
    client() {
      return {
        statusOf(id) {
          return id === 'host-linux'
            ? makeHostStatus('host-linux', {
                connection: hostOnline
                  ? { state: 'online', address: '127.0.0.1:4444' }
                  : { state: 'offline' },
              })
            : null
        },
      }
    },
    list() {
      return [
        {
          id: 'host-linux',
          name: 'Dev Linux',
          platform: 'Ubuntu 24.04',
          online: hostOnline,
          state: hostOnline ? 'online' : 'offline',
          version: '2.0.0',
          via: 'direct',
        },
      ]
    },
    subscribe(fn) {
      hubListeners.add(fn)
      return () => hubListeners.delete(fn)
    },
    settingsGeneration(hostId) {
      return hostId === 'host-linux' && hostOnline ? 2 : null
    },
    viaOfHost() {
      return 'direct'
    },
    port(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) {
        const err = new Error('host offline')
        err.code = 'agent_unavailable'
        throw err
      }
      return {
        async request(method) {
          if (method === 'projects.list') return []
          if (method === 'agents.list') return []
          if (method === 'agents.options') return []
          if (method === 'sessions.list') return []
          return null
        },
      }
    },
    terminalPort(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) {
        const err = new Error('host offline')
        err.code = 'agent_unavailable'
        throw err
      }
      return {
        allowed: () => false,
        onEvent: () => () => {},
        onAllowedChange: () => () => {},
        async request() {
          throw new Error('unexpected terminal RPC')
        },
      }
    },
    workspacePort(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) {
        const err = new Error('host offline')
        err.code = 'agent_unavailable'
        throw err
      }
      return {
        generation: 2,
        port: {
          async request(method) {
            if (method === 'projects.list') return []
            if (method === 'agents.list') return []
            if (method === 'agents.options') return []
            if (method === 'sessions.list') return []
            return null
          },
        },
      }
    },
    dataControlPort(hostId) {
      if (hostId !== 'host-linux' || !hostOnline) {
        const err = new Error('host offline')
        err.code = 'agent_unavailable'
        throw err
      }
      return {
        generation: 2,
        async info() {
          return { remoteDataControl: true }
        },
        async settingsGet() {
          return structuredClone(remoteSettings)
        },
        async settingsUpdate(patch) {
          Object.assign(remoteSettings.remote, patch.remote ?? {})
          return structuredClone(remoteSettings)
        },
        async forwardsStatus() {
          return { enabled: remoteSettings.remote.allowUserForwards, activeTunnels: [] }
        },
        async disconnectAllForwards() {
          return { disconnected: 0 }
        },
        async listHostPorts() {
          return [{ port: 3000, host: '127.0.0.1', process: 'vite' }]
        },
        async inboxStatus() {
          return { dir: '/tmp/inbox', freeBytes: 0, recent: [] }
        },
      }
    },
    async openDataStreamForGeneration(hostId, generation, target) {
      if (
        hostId !== 'host-linux' ||
        generation !== 2 ||
        target.kind !== 'core' ||
        target.service !== 'forward'
      ) {
        const err = new Error('stale generation')
        err.code = 'session_closed'
        throw err
      }
      let closed = false
      return {
        id: `s-${++streamSeq}`,
        get closed() {
          return closed
        },
        localEnded: false,
        sendCredit: 65536,
        onData: () => () => {},
        onEnd: () => () => {},
        onClose: () => () => {},
        consume: () => {},
        write: async () => {},
        end: async () => {
          closed = true
        },
        cancel: async () => {
          closed = true
        },
      }
    },
  }

  const ctx = {
    profile: '/never-used-profile',
    locale: () => 'en',
    cloud: () => false,
    port: {
      async request(method, params) {
        localCalls.push([method, params])
        throw new Error('local port must never be used for remote workspace tunnels')
      },
    },
    emit() {},
  }

  const service = new RemoteWorkspaceService(ctx, hub, {
    tunnelsOptions: {
      listenLoopback: fakeListenLoopback,
      isBlockedLocalPort: () => false,
    },
  })

  const openedWs = await service.handle(0, 1, {
    action: 'open',
    hostId: 'host-linux',
    generation: 2,
  })
  await service.drain()

  // Caller-supplied hostId must be rejected on workspace-scoped tunnels action.
  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'tunnels',
        workspaceId: openedWs.workspaceId,
        generation: 2,
        hostId: 'host-other',
        op: 'status',
      }),
    (err) => err.code === 'unexpected_field',
  )

  // Stale generation must be rejected.
  await assert.rejects(
    () =>
      service.handle(0, 3, {
        action: 'tunnels',
        workspaceId: openedWs.workspaceId,
        generation: 99,
        op: 'status',
      }),
    (err) => err.code === 'session_closed',
  )

  // Status returns snapshot for the workspace's host without touching local port.
  const status = await service.handle(0, 4, {
    action: 'tunnels',
    workspaceId: openedWs.workspaceId,
    generation: 2,
    op: 'status',
  })
  assert.equal(status.hostId, 'host-linux')
  assert.equal(status.remoteDataControl, true)
  assert.equal(status.ports.length, 1)
  assert.equal(status.ports[0].port, 3000)

  // Open & close a client tunnel through workspace tunnels action.
  const openRes = await service.handle(0, 5, {
    action: 'tunnels',
    workspaceId: openedWs.workspaceId,
    generation: 2,
    op: 'openTunnel',
    target: '3000',
  })
  assert.equal(openRes.opened.remotePort, 3000)
  assert.equal(openRes.snapshot.clientTunnels.length, 1)

  const closeRes = await service.handle(0, 6, {
    action: 'tunnels',
    workspaceId: openedWs.workspaceId,
    generation: 2,
    op: 'closeTunnel',
    tunnelId: openRes.opened.id,
  })
  assert.equal(closeRes.closedId, openRes.opened.id)
  assert.equal(closeRes.snapshot.clientTunnels.length, 0)

  // Re-open one tunnel and verify service.close() disposes owned tunnels cleanly.
  await service.handle(0, 7, {
    action: 'tunnels',
    workspaceId: openedWs.workspaceId,
    generation: 2,
    op: 'openTunnel',
    target: '127.0.0.1:8080',
  })
  await service.close()
  assert.equal(localCalls.length, 0)
  assert.ok(servers.length === 2 && servers.every((s) => s.isClosed()))
}

if (import.meta.main) {
  const prebuiltKernel = process.env.KETTU_TEST_KERNEL_FILE
  if (prebuiltKernel) {
    const { runnerImport } = await import('vite')
    const sharedAlias = path.resolve(import.meta.dirname, '../../../src/shared')
    const commonOpts = {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': sharedAlias } },
      define: { __KETTU_KERNEL_FILE__: JSON.stringify(prebuiltKernel) },
      plugins: [
        {
          name: 'kettu-test-virtual-page-runtime',
          resolveId(id) {
            return id === 'virtual:kettu-page-runtime' ? '\0virtual:kettu-page-runtime' : null
          },
          load(id) {
            return id === '\0virtual:kettu-page-runtime' ? 'export default ""\n' : null
          },
        },
      ],
      logLevel: 'silent',
    }
    const { module: remoteMod } = await runnerImport(
      path.join(import.meta.dirname, 'live-remote-workspace.ts'),
      commonOpts,
    )
    const { module: clientMod } = await runnerImport(
      path.join(import.meta.dirname, 'live-client.ts'),
      commonOpts,
    )
    await verifyLiveRemoteWorkspace(remoteMod.RemoteWorkspaceService, clientMod.LiveClient, {
      isRemoteHostMethodAllowed: remoteMod.isRemoteHostMethodAllowed,
      ALLOWED_REMOTE_SERVICES: remoteMod.ALLOWED_REMOTE_SERVICES,
      DESKTOP_LOCAL_SERVICES: remoteMod.DESKTOP_LOCAL_SERVICES,
      createRemoteMarketAdmin: remoteMod.createRemoteMarketAdmin,
    })
    await verifyRemoteCloseLifecycle(remoteMod.RemoteWorkspaceService)
    await verifyRemoteTerminalWiring(remoteMod.RemoteWorkspaceService)
    await verifyRemoteTunnelsWiring(remoteMod.RemoteWorkspaceService)
    console.log('Live remote workspace checks passed.')
  } else {
    const { build } = await import('vite')
    const outDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-remote-workspace-'))
    try {
      await build({
        configFile: path.join(import.meta.dirname, 'vite.config.mts'),
        envDir: false,
        logLevel: 'silent',
        build: {
          outDir,
          rolldownOptions: {
            input: {
              'live-remote-workspace': path.join(import.meta.dirname, 'live-remote-workspace.ts'),
            },
          },
        },
      })
      const require = createRequire(import.meta.url)
      const remoteMod = require(path.join(outDir, 'live-remote-workspace.cjs'))
      const clientMod = require(path.join(outDir, 'live-client.cjs'))
      await verifyLiveRemoteWorkspace(remoteMod.RemoteWorkspaceService, clientMod.LiveClient, {
        isRemoteHostMethodAllowed: remoteMod.isRemoteHostMethodAllowed,
        ALLOWED_REMOTE_SERVICES: remoteMod.ALLOWED_REMOTE_SERVICES,
        DESKTOP_LOCAL_SERVICES: remoteMod.DESKTOP_LOCAL_SERVICES,
        createRemoteMarketAdmin: remoteMod.createRemoteMarketAdmin,
      })
      await verifyRemoteCloseLifecycle(remoteMod.RemoteWorkspaceService)
      await verifyRemoteTerminalWiring(remoteMod.RemoteWorkspaceService)
      await verifyRemoteTunnelsWiring(remoteMod.RemoteWorkspaceService)
      console.log('Live remote workspace checks passed.')
    } finally {
      await rm(outDir, { recursive: true, force: true })
    }
  }
}
