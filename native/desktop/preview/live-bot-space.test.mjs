// Run alone with `node native/desktop/preview/live-bot-space.test.mjs` or pass BotSpaceService.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { deflateRawSync } from 'node:zlib'

const TINY_PNG_BYTES = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
)

const SECRET_TOKEN = 'sk-secret-canary-token-998877665544332211'
const SECRET_MEDIA_URL = 'kettu-media://secret-token-xyz/file.png'
const RAW_WORKSPACE_ABS = '/Users/alice/.kettu/bots/bot_alpha/workspace'

/** Minimal deterministic ZIP builder for tests (Store/Deflate + optional Unix symlink attr). */
function buildTestZip(entries) {
  const locals = []
  const centrals = []
  let offset = 0

  for (const entry of entries) {
    const nameBuf = Buffer.from(entry.path, 'utf8')
    const rawBuf = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data, 'utf8')
    const useDeflate = entry.deflate === true
    const compBuf = useDeflate ? deflateRawSync(rawBuf) : rawBuf
    const method = useDeflate ? 8 : 0

    const local = Buffer.alloc(30 + nameBuf.length)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt16LE(0, 6)
    local.writeUInt16LE(method, 8)
    local.writeUInt32LE(0, 14)
    local.writeUInt32LE(compBuf.length, 18)
    local.writeUInt32LE(rawBuf.length, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    local.writeUInt16LE(0, 28)
    nameBuf.copy(local, 30)

    locals.push(local, compBuf)

    const central = Buffer.alloc(46 + nameBuf.length)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE((3 << 8) | 20, 4) // Unix made-by
    central.writeUInt16LE(20, 6)
    central.writeUInt16LE(0, 8)
    central.writeUInt16LE(method, 10)
    central.writeUInt32LE(0, 16)
    central.writeUInt32LE(compBuf.length, 20)
    central.writeUInt32LE(rawBuf.length, 24)
    central.writeUInt16LE(nameBuf.length, 28)
    central.writeUInt16LE(0, 30)
    central.writeUInt16LE(0, 32)
    central.writeUInt16LE(0, 34)
    central.writeUInt16LE(0, 36)
    const mode = entry.symlink ? 0o120777 : 0o100644
    central.writeUInt32LE((mode << 16) >>> 0, 38)
    central.writeUInt32LE(offset, 42)
    nameBuf.copy(central, 46)

    centrals.push(central)
    offset += local.length + compBuf.length
  }

  const cdBuf = Buffer.concat(centrals)
  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(0x06054b50, 0)
  eocd.writeUInt16LE(0, 4)
  eocd.writeUInt16LE(0, 6)
  eocd.writeUInt16LE(entries.length, 8)
  eocd.writeUInt16LE(entries.length, 10)
  eocd.writeUInt32LE(cdBuf.length, 12)
  eocd.writeUInt32LE(offset, 16)
  eocd.writeUInt16LE(0, 20)

  return Buffer.concat([...locals, cdBuf, eocd])
}

export async function verifyLiveBotSpace({ BotSpaceService }) {
  const calls = []
  const emitted = []
  let exportTooLarge = false
  let clock = 1_700_000_000_000
  let localWorkspaceDir = null
  let memoryBotEnabled = true
  let memoryExternalBackend = false
  let failMemoryQuery = false
  const botMemories = new Map([
    [
      'bot_alpha',
      [
        {
          id: 'release-checklist',
          title: 'Release checklist',
          description: 'Always run release verification before tagging',
          body: '1. Run unit tests\n2. Verify changelog\n3. Tag release',
          createdAt: 1_700_000_000_000,
          updatedAt: 1_700_000_000_500,
          source: { agentId: 'claude-code', sessionId: 'sess_1' },
        },
        {
          id: 'locked-policy',
          title: 'Immutable policy',
          description: 'External read-only entry',
          body: 'Do not mutate externally managed rules.',
          createdAt: 1_700_000_000_000,
          updatedAt: 1_700_000_000_100,
          source: { agentId: null, sessionId: 'plugin:ext-mem' },
          readOnly: true,
        },
      ],
    ],
  ])

  const botAlpha = {
    id: 'bot_alpha',
    name: 'Release Shepherd',
    handle: 'alpha',
    description: 'Coordinates releases.',
    avatar: { kind: 'preset', preset: 'fox', palette: 'fox' },
    agentId: 'codex',
    model: 'gpt-5.2-codex',
    effort: 'medium',
    paused: false,
    status: 'idle',
    mainSessionId: 'sess_alpha_main',
    chats: [
      {
        id: 'chat_main',
        kind: 'main',
        sessionId: 'sess_alpha_main',
        title: 'Main',
        isDefault: true,
        archived: false,
        createdAt: 100,
        updatedAt: 200,
      },
    ],
    handoffs: [
      {
        id: 'ho_1',
        fromBotId: 'bot_alpha',
        toBotId: 'bot_beta',
        title: 'Review release notes',
        status: 'running',
        createdAt: 1000,
        endedAt: null,
      },
    ],
  }
  const botBeta = {
    id: 'bot_beta',
    name: 'Review Owl',
    handle: 'beta',
    description: 'Reviews diffs.',
    avatar: { kind: 'preset', preset: 'owl', palette: 'indigo' },
    agentId: 'claude',
    model: null,
    effort: null,
    paused: false,
    status: 'idle',
    mainSessionId: 'sess_beta_main',
    chats: [],
  }

  let proposals = [
    {
      sessionId: 'sess_ext_1',
      entryId: 'entry_mem_1',
      title: 'Always run cargo fmt',
      description: 'Before opening PRs in native/desktop',
      createdAt: 500,
    },
  ]

  const requests = new Map([
    [
      'req_delivery',
      {
        id: 'req_delivery',
        botId: 'bot_alpha',
        title: 'Fix desktop build',
        prompt: 'Fix build',
        source: { kind: 'main' },
        targetHostId: null,
        targetHostName: 'This computer',
        targetPlatform: 'win32',
        projectPath: '/repo/kettu',
        projectName: 'kettu',
        agentId: 'codex',
        model: null,
        scope: 'commands',
        level: 'commands',
        worktree: true,
        branch: 'bot/fix-build',
        sessionId: 'sess_work_deliv',
        status: 'delivered',
        summary: 'Fixed build issue',
        error: null,
        dedupKey: null,
        createdAt: 100,
        updatedAt: 300,
        startedAt: 110,
        endedAt: 290,
        archivedAt: null,
        delivery: {
          summary: 'Fixed build and added tests',
          checks: [{ name: 'vitest', ok: true, count: 12 }],
          checksMs: 1200,
          rule: null,
          steps: [],
          base: 'main',
          added: 42,
          removed: 7,
          files: 3,
          reportedAt: 280,
        },
      },
    ],
    [
      'req_failed',
      {
        id: 'req_failed',
        botId: 'bot_alpha',
        title: 'Flaky CI run',
        prompt: 'Run tests',
        source: { kind: 'routine' },
        targetHostId: null,
        targetHostName: 'This computer',
        targetPlatform: 'win32',
        projectPath: '/repo/kettu',
        projectName: 'kettu',
        agentId: 'codex',
        model: null,
        scope: 'read',
        level: 'read',
        worktree: false,
        branch: null,
        sessionId: 'sess_work_fail',
        status: 'failed',
        summary: null,
        error: 'Request timed out',
        dedupKey: null,
        createdAt: 200,
        updatedAt: 400,
        startedAt: 210,
        endedAt: 390,
        archivedAt: null,
      },
    ],
    [
      'req_queued',
      {
        id: 'req_queued',
        botId: 'bot_alpha',
        title: 'Queued task',
        prompt: 'Do next',
        source: { kind: 'main' },
        targetHostId: null,
        targetHostName: 'This computer',
        targetPlatform: 'win32',
        projectPath: '/repo/kettu',
        projectName: 'kettu',
        agentId: 'codex',
        model: null,
        scope: 'read',
        level: 'read',
        worktree: false,
        branch: null,
        sessionId: null,
        status: 'queued',
        summary: null,
        error: null,
        dedupKey: null,
        createdAt: 250,
        updatedAt: 250,
        startedAt: null,
        endedAt: null,
        archivedAt: null,
      },
    ],
    [
      'req_waiting_host',
      {
        id: 'req_waiting_host',
        botId: 'bot_alpha',
        title: 'Build on Mac',
        prompt: 'Build macOS',
        source: { kind: 'main' },
        targetHostId: 'host_mac_offline',
        targetHostName: 'Mac Studio',
        targetPlatform: 'darwin',
        projectPath: '/repo/kettu',
        projectName: 'kettu',
        agentId: 'codex',
        model: null,
        scope: 'commands',
        level: 'commands',
        worktree: true,
        branch: null,
        sessionId: null,
        status: 'waiting_host',
        summary: null,
        error: null,
        dedupKey: null,
        createdAt: 260,
        updatedAt: 260,
        startedAt: null,
        endedAt: null,
        archivedAt: null,
      },
    ],
    [
      'req_other_bot',
      {
        id: 'req_other_bot',
        botId: 'bot_beta',
        title: 'Beta job',
        prompt: 'Private to beta',
        source: { kind: 'main' },
        targetHostId: null,
        targetHostName: 'This computer',
        targetPlatform: 'win32',
        projectPath: '/repo/kettu',
        projectName: 'kettu',
        agentId: 'claude',
        model: null,
        scope: 'read',
        level: 'read',
        worktree: false,
        branch: null,
        sessionId: 'sess_beta_work',
        status: 'failed',
        summary: null,
        error: 'failed',
        dedupKey: null,
        createdAt: 100,
        updatedAt: 100,
        startedAt: 100,
        endedAt: 100,
        archivedAt: null,
      },
    ],
  ])

  const botsMap = new Map([
    [botAlpha.id, botAlpha],
    [botBeta.id, botBeta],
  ])

  const createdDrafts = []
  const savedMemories = []
  const addedSpaceFiles = []

  const ctx = {
    locale: () => 'en',
    cloud: () => false,
    profile: '/tmp/profile',
    emit: (id, data) => emitted.push({ id, data }),
    session: (rowId) => (rowId === 0 ? 'sess_user_active' : ''),
    listed: () => true,
    port: {
      request: async (method, params) => {
        calls.push({ method, params })
        switch (method) {
          case 'bots.get': {
            const found = botsMap.get(params.botId)
            if (!found) throw new Error('not found')
            return found
          }
          case 'bots.list':
            return {
              bots: [...botsMap.values()],
              requests: [...requests.values()],
              channels: [],
            }
          case 'bots.spaceList':
            return {
              botId: params.botId,
              displayPath: RAW_WORKSPACE_ABS,
              totalBytes: 4096,
              notes: [
                {
                  name: 'notes',
                  path: 'notes',
                  kind: 'folder',
                  size: 0,
                  itemCount: 1,
                  updatedAt: 100,
                },
                { name: 'plan.md', path: 'notes/plan.md', kind: 'file', size: 120, updatedAt: 200 },
              ],
              inbox: [
                {
                  name: 'spec.txt',
                  path: 'inbox/spec.txt',
                  kind: 'file',
                  size: 80,
                  updatedAt: 300,
                },
              ],
              temp: [],
            }
          case 'bots.workspaceList':
            return {
              botId: params.botId,
              displayPath: RAW_WORKSPACE_ABS,
              currentPath: params.path ?? '',
              totalBytes: 4096,
              entries: [
                {
                  name: 'plan.md',
                  path: `${params.path}/plan.md`,
                  kind: 'file',
                  size: 120,
                  updatedAt: 200,
                },
              ],
            }
          case 'bots.workspaceRead':
            if (params.path === 'inbox/remote.png') {
              return {
                path: params.path,
                content: '',
                truncated: false,
                size: TINY_PNG_BYTES.byteLength,
                binary: true,
                workspacePath: RAW_WORKSPACE_ABS,
                media: {
                  kind: 'image',
                  url: SECRET_MEDIA_URL,
                  mimeType: 'image/png',
                  size: TINY_PNG_BYTES.byteLength,
                },
              }
            }
            if (params.path === 'inbox/local.png' && localWorkspaceDir) {
              return {
                path: params.path,
                content: '',
                truncated: false,
                size: TINY_PNG_BYTES.byteLength,
                binary: true,
                workspacePath: localWorkspaceDir,
                media: {
                  kind: 'image',
                  url: SECRET_MEDIA_URL,
                  mimeType: 'image/png',
                  size: TINY_PNG_BYTES.byteLength,
                },
              }
            }
            if (params.path === 'inbox/huge.png') {
              return {
                path: params.path,
                content: '',
                truncated: false,
                size: 6 * 1024 * 1024,
                binary: true,
                workspacePath: RAW_WORKSPACE_ABS,
                media: {
                  kind: 'image',
                  url: SECRET_MEDIA_URL,
                  mimeType: 'image/png',
                  size: 6 * 1024 * 1024,
                },
              }
            }
            if (params.path === 'inbox/vector.svg') {
              return {
                path: params.path,
                content: '',
                truncated: false,
                size: 128,
                binary: true,
                workspacePath: RAW_WORKSPACE_ABS,
                media: {
                  kind: 'image',
                  url: SECRET_MEDIA_URL,
                  mimeType: 'image/svg+xml',
                  size: 128,
                },
              }
            }
            if (params.path.endsWith('.png')) {
              return {
                path: params.path,
                content: '',
                truncated: false,
                size: 2048,
                binary: true,
                workspacePath: RAW_WORKSPACE_ABS,
                media: { kind: 'image', url: SECRET_MEDIA_URL, mimeType: 'image/png', size: 2048 },
              }
            }
            return {
              path: params.path,
              content: '# Release plan\nShip safely.',
              truncated: false,
              size: 27,
              binary: false,
              workspacePath: RAW_WORKSPACE_ABS,
            }
          case 'media.read':
            if (params.projectPath === RAW_WORKSPACE_ABS && params.path === 'inbox/remote.png') {
              return {
                kind: 'granted',
                media: { kind: 'image', mimeType: 'image/png', size: TINY_PNG_BYTES.byteLength },
                data: TINY_PNG_BYTES.toString('base64'),
                eof: true,
              }
            }
            return { kind: 'denied' }
          case 'memory.overview':
            return {
              enabled: true,
              botEnabled: memoryBotEnabled,
              global: [],
              projects: [],
              importable: 0,
              availableBackends: memoryExternalBackend
                ? [
                    {
                      id: 'plugin:p1234567890ab:mem0',
                      pluginId: 'p1234567890ab',
                      backendId: 'mem0',
                      name: 'Mem0 Cloud',
                      layers: ['bot'],
                      capabilities: {
                        semanticSearch: true,
                        write: true,
                        update: true,
                        delete: true,
                        sessionContext: true,
                      },
                      state: 'ready',
                    },
                  ]
                : [],
              layers: {
                global: {
                  backendId: 'builtin',
                  overridden: false,
                  state: 'ready',
                  capabilities: null,
                },
                project: {
                  backendId: 'builtin',
                  overridden: false,
                  state: 'ready',
                  capabilities: null,
                },
                bot: memoryExternalBackend
                  ? {
                      backendId: 'plugin:p1234567890ab:mem0',
                      overridden: true,
                      state: 'ready',
                      capabilities: {
                        semanticSearch: true,
                        write: true,
                        update: true,
                        delete: true,
                      },
                    }
                  : {
                      backendId: 'builtin',
                      overridden: false,
                      state: 'ready',
                      capabilities: {
                        semanticSearch: false,
                        write: true,
                        update: true,
                        delete: true,
                      },
                    },
              },
            }
          case 'memory.query': {
            if (failMemoryQuery) throw new Error('unsupported')
            const list = botMemories.get(params.scope.botId) ?? []
            const q = (params.query ?? '').toLowerCase()
            const filtered = q
              ? list.filter((e) =>
                  [e.title, e.description, e.body].some((s) => s.toLowerCase().includes(q)),
                )
              : list
            const offset = params.offset ?? 0
            const limit = params.limit ?? 50
            return {
              items: filtered.slice(offset, offset + limit),
              hasMore: filtered.length > offset + limit,
              total: filtered.length,
              mode: 'keyword',
            }
          }
          case 'memory.list':
            return [...(botMemories.get(params.scope.botId) ?? [])]
          case 'memory.get':
            return (
              (botMemories.get(params.scope.botId) ?? []).find((e) => e.id === params.id) ?? null
            )
          case 'memory.save': {
            savedMemories.push(params)
            const list = botMemories.get(params.scope.botId) ?? []
            clock += 1000
            if (params.id === null) {
              const created = {
                id: `mem-${savedMemories.length}`,
                title: params.draft.title,
                description: params.draft.description,
                body: params.draft.body,
                createdAt: clock,
                updatedAt: clock,
                source: { agentId: null, sessionId: null },
              }
              list.unshift(created)
              botMemories.set(params.scope.botId, list)
              return created
            }
            const idx = list.findIndex((e) => e.id === params.id)
            if (idx < 0) throw new Error('not_found')
            const updated = {
              ...list[idx],
              title: params.draft.title,
              description: params.draft.description,
              body: params.draft.body,
              updatedAt: clock,
            }
            list[idx] = updated
            return updated
          }
          case 'memory.remove': {
            const list = botMemories.get(params.scope.botId) ?? []
            botMemories.set(
              params.scope.botId,
              list.filter((e) => e.id !== params.id),
            )
            return undefined
          }
          case 'bots.spaceAdd':
            addedSpaceFiles.push({
              botId: params.botId,
              name: params.name,
              byteLength: params.bytes.byteLength,
            })
            return {
              name: params.name,
              path: `inbox/${params.name}`,
              kind: 'file',
              size: params.bytes.byteLength,
              updatedAt: clock,
            }
          case 'bots.workspaceClean':
            return { removed: params.path ? 1 : 3 }
          case 'bots.workspaceReveal':
            return { ok: true }
          case 'bots.memoryProposals':
            return [...proposals]
          case 'bots.answerMemoryProposal':
            proposals = proposals.filter(
              (p) => p.sessionId !== params.sessionId || p.entryId !== params.entryId,
            )
            return undefined
          case 'bots.deliveryAction': {
            const r = requests.get(params.requestId)
            r.delivery = {
              ...r.delivery,
              choice:
                params.action === 'discard'
                  ? 'discard'
                  : params.action === 'merge'
                    ? 'merge'
                    : r.delivery.choice,
              ...(params.action === 'hold' ? { held: true } : {}),
              ...(params.action === 'continue' ? { held: undefined } : {}),
              steps:
                params.action === 'merge'
                  ? [{ kind: 'merge', state: 'done', into: 'main' }]
                  : r.delivery.steps,
            }
            return r
          }
          case 'bots.retryPending': {
            const r = requests.get(params.requestId)
            r.status = 'running'
            return r
          }
          case 'bots.moveToFront': {
            const r = requests.get(params.requestId)
            r.updatedAt = clock
            return r
          }
          case 'bots.moveRequest': {
            const r = requests.get(params.requestId)
            r.targetHostId = params.hostId
            r.status = 'queued'
            return r
          }
          case 'bots.archiveDone':
            return { archived: 1 }
          case 'bots.archiveRequests':
            return {
              requests: params.requestIds.map((rid) => {
                const r = requests.get(rid)
                r.archivedAt = clock
                return r
              }),
            }
          case 'bots.unarchiveRequests':
            return {
              requests: params.requestIds.map((rid) => {
                const r = requests.get(rid)
                r.archivedAt = null
                return r
              }),
            }
          case 'bots.cleanupRequests':
            return {
              requests: params.requestIds.map((rid) => {
                const r = requests.get(rid)
                r.archivedAt = clock
                r.status = 'cancelled'
                return r
              }),
            }
          case 'bots.deleteRequests': {
            for (const rid of params.requestIds) requests.delete(rid)
            return { deletedRequestIds: params.requestIds, deletedSessionIds: ['sess_work_fail'] }
          }
          case 'bots.copyAsMySession':
            return {
              session: { id: 'sess_copied_1', title: 'Copied work session' },
              hostId: null,
            }
          case 'bots.detachSession':
            return { ok: true }
          case 'bots.handoff':
            return { botSessionId: 'sess_handoff_target', entryId: 'entry_handoff_1' }
          case 'bots.export': {
            const size = exportTooLarge ? 9 * 1024 * 1024 : 128
            const buf = new Uint8Array(size)
            buf[0] = 0x50
            buf[1] = 0x4b
            return { fileName: 'Release Shepherd-2026.zip', bytes: buf.buffer }
          }
          case 'bots.listTargets':
            return {
              targets: [
                {
                  hostId: null,
                  name: 'This PC',
                  platform: 'win32',
                  online: true,
                  self: true,
                  projects: [],
                  agents: [],
                  load: null,
                },
                {
                  hostId: 'host_mac_online',
                  name: 'MacBook Pro',
                  platform: 'darwin',
                  online: true,
                  self: false,
                  projects: [],
                  agents: [],
                  load: null,
                },
                {
                  hostId: 'host_mac_offline',
                  name: 'Mac Studio',
                  platform: 'darwin',
                  online: false,
                  self: false,
                  projects: [],
                  agents: [],
                  load: null,
                },
              ],
            }
          case 'bots.moveHome':
            return undefined
          case 'bots.create': {
            createdDrafts.push(params)
            const created = {
              id: `bot_created_${createdDrafts.length}`,
              name: params.name,
              handle: params.handle,
              description: params.description ?? '',
              avatar: params.avatar,
              agentId: params.agentId,
              paused: false,
              status: 'idle',
              chats: [],
            }
            botsMap.set(created.id, created)
            return created
          }
          case 'bots.delete':
            botsMap.delete(params.botId)
            return undefined
          case 'agents.list':
            return [
              { id: 'fake-agent', state: 'ready', hidden: false },
              { id: 'claude', state: 'ready', hidden: false, disabled: true },
              { id: 'codex', state: 'available', hidden: false },
            ]
          case 'migration.detect':
            return {
              sources: [
                {
                  source: 'orca',
                  label: 'Orca',
                  detected: true,
                  inspectedPaths: ['/Users/alice/.orca'],
                  foundPaths: ['/Users/alice/.orca'],
                },
              ],
              cache: {
                cached: false,
                version: null,
                sizeBytes: 0,
                sha256: null,
                verified: false,
                updatedAt: null,
              },
            }
          case 'migration.scan':
            return {
              plan: {
                schemaVersion: 1,
                migratorVersion: '0.1.0',
                generatedAt: '2026-01-01T00:00:00Z',
                sources: [],
                projects: [],
                sessions: [],
                bots: [
                  {
                    id: 'orca_bot_1',
                    source: 'orca',
                    name: 'Orca Helper',
                    handle: 'alpha',
                    description: 'Detected external bot',
                    roleMarkdown: 'Help carefully.',
                    memories: [{ filename: 'm1.md', content: 'Rule 1' }],
                    skillRefs: [],
                    routines: [{ name: 'Daily', schedule: '0 9 * * *', enabled: false }],
                    sourcePath: '/Users/alice/.orca/bots/helper',
                    roleSource: 'SOUL.md',
                  },
                ],
                repoInitScripts: [],
                skipped: [
                  { source: 'orca', category: 'credential', label: '.env', reason: 'secret' },
                ],
                warnings: [],
              },
              migrator: null,
              sourceKind: 'orca',
              sourceLabel: 'Orca',
              summary: {},
            }
          case 'migration.apply':
            assert.deepEqual(params.options.botOverrides[0].grants, [])
            assert.equal(params.options.importProjects, false)
            assert.equal(params.options.importSessions, false)
            assert.equal(params.options.importRepoInitScripts, false)
            return {
              projectsAdded: 0,
              projectsSkipped: 0,
              sessionsImported: 0,
              sessionsNativeImported: 0,
              sessionsReplicaImported: 0,
              sessionsSkipped: 0,
              sessionsFailed: 0,
              botsCreated: 1,
              botMemoriesImported: 1,
              botRoutinesCreatedPaused: 1,
              repoInitScriptsSaved: 0,
              skippedItems: [],
              warnings: [],
              cacheCleared: true,
              errors: [],
              createdBotIds: ['bot_migrated_1'],
            }
          default:
            assert.fail(`Unexpected host RPC: ${method}`)
        }
      },
    },
  }

  const service = new BotSpaceService(ctx, { now: () => clock })

  // 1. Reject non-space actions and unexpected fields.
  await assert.rejects(() => service.handle(0, 1, { action: 'list' }), { code: 'invalid_request' })
  await assert.rejects(
    () => service.handle(0, 1, { action: 'space.list', botId: 'bot_alpha', extra: 1 }),
    { code: 'unexpected_field' },
  )

  // 2. Space list, folder browsing, read (verify zero host abs path or media URL leaks!).
  const spaceList = await service.handle(0, 1, { action: 'space.list', botId: 'bot_alpha' })
  assert.equal(spaceList.notes.length, 2)
  assert.equal(spaceList.inbox.length, 1)
  assert(!JSON.stringify(spaceList).includes(RAW_WORKSPACE_ABS))

  const folder = await service.handle(0, 2, {
    action: 'space.folderList',
    botId: 'bot_alpha',
    path: 'notes/sub',
  })
  assert.equal(folder.currentPath, 'notes/sub')
  assert.equal(folder.breadcrumbs.length, 2)
  await assert.rejects(
    () => service.handle(0, 3, { action: 'space.folderList', botId: 'bot_alpha', path: '../etc' }),
    { code: 'invalid_path' },
  )

  const readText = await service.handle(0, 4, {
    action: 'space.read',
    botId: 'bot_alpha',
    path: 'notes/plan.md',
  })
  assert.equal(readText.binary, false)
  assert.match(readText.content, /Release plan/)
  assert(!JSON.stringify(readText).includes(RAW_WORKSPACE_ABS))

  const readImg = await service.handle(0, 5, {
    action: 'space.read',
    botId: 'bot_alpha',
    path: 'inbox/pic.png',
  })
  assert.equal(readImg.binary, true)
  assert.equal(readImg.mediaKind, 'image')
  assert(!JSON.stringify(readImg).includes(SECRET_MEDIA_URL))

  // 3. Space add, reveal, clean (clean requires confirmed: true).
  const added = await service.handle(0, 6, {
    action: 'space.add',
    botId: 'bot_alpha',
    name: 'brief.txt',
    base64: Buffer.from('hello bot').toString('base64'),
  })
  assert.equal(added.entry.path, 'inbox/brief.txt')
  await assert.rejects(
    () =>
      service.handle(0, 7, {
        action: 'space.add',
        botId: 'bot_alpha',
        name: '../evil.txt',
        base64: Buffer.from('x').toString('base64'),
      }),
    { code: 'invalid_path' },
  )
  // Single-file delete runs directly (upstream BotSpaceSection); full workspace clear requires confirmed: true.
  const cleanedSingle = await service.handle(0, 8, {
    action: 'space.clean',
    botId: 'bot_alpha',
    path: 'inbox/brief.txt',
  })
  assert.equal(cleanedSingle.removed, 1)
  await assert.rejects(() => service.handle(0, 81, { action: 'space.clean', botId: 'bot_alpha' }), {
    code: 'operation_restricted',
  })
  const cleanedAll = await service.handle(0, 9, {
    action: 'space.clean',
    botId: 'bot_alpha',
    confirmed: true,
  })
  assert.equal(cleanedAll.removed, 3)

  // Inline image preview: local realpath read, remote media.read, SVG rejected, huge flagged.
  localWorkspaceDir = await mkdtemp(join(tmpdir(), 'kettu-space-img-'))
  try {
    await mkdir(join(localWorkspaceDir, 'inbox'), { recursive: true })
    await writeFile(join(localWorkspaceDir, 'inbox', 'local.png'), TINY_PNG_BYTES)
    const localImg = await service.handle(0, 91, {
      action: 'space.read',
      botId: 'bot_alpha',
      path: 'inbox/local.png',
    })
    assert.equal(localImg.binary, true)
    assert.equal(localImg.mediaKind, 'image')
    assert.equal(localImg.mediaMimeType, 'image/png')
    assert.equal(localImg.mediaTooLarge, false)
    assert.equal(
      localImg.imageDataUrl,
      `data:image/png;base64,${TINY_PNG_BYTES.toString('base64')}`,
    )
    assert(!JSON.stringify(localImg).includes(localWorkspaceDir))
  } finally {
    await rm(localWorkspaceDir, { recursive: true, force: true })
    localWorkspaceDir = null
  }
  const remoteImg = await service.handle(0, 92, {
    action: 'space.read',
    botId: 'bot_alpha',
    path: 'inbox/remote.png',
  })
  assert.equal(remoteImg.imageDataUrl, `data:image/png;base64,${TINY_PNG_BYTES.toString('base64')}`)
  assert(!JSON.stringify(remoteImg).includes(RAW_WORKSPACE_ABS))
  const hugeImg = await service.handle(0, 93, {
    action: 'space.read',
    botId: 'bot_alpha',
    path: 'inbox/huge.png',
  })
  assert.equal(hugeImg.imageDataUrl, null)
  assert.equal(hugeImg.mediaTooLarge, true)
  const svgImg = await service.handle(0, 94, {
    action: 'space.read',
    botId: 'bot_alpha',
    path: 'inbox/vector.svg',
  })
  assert.equal(svgImg.imageDataUrl, null)
  assert.equal(svgImg.mediaMimeType, 'image/svg+xml')
  const revealed = await service.handle(0, 10, {
    action: 'space.reveal',
    botId: 'bot_alpha',
  })
  assert.equal(revealed.ok, true)

  // 4. Memory proposals list + answer + push event.
  const propList = await service.handle(0, 11, {
    action: 'space.memoryProposals',
    botId: 'bot_alpha',
  })
  assert.equal(propList.proposals.length, 1)
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'space.answerMemoryProposal',
        botId: 'bot_alpha',
        sessionId: 'sess_ext_1',
        entryId: 'entry_mem_1',
        decision: 'approve',
      }),
    { code: 'invalid_request' },
  )
  const answered = await service.handle(0, 13, {
    action: 'space.answerMemoryProposal',
    botId: 'bot_alpha',
    sessionId: 'sess_ext_1',
    entryId: 'entry_mem_1',
    decision: 'remember',
  })
  assert.equal(answered.proposals.length, 0)
  service.receive({
    type: 'bot.memoryProposals',
    botId: 'bot_alpha',
    proposals: [{ sessionId: 's1', entryId: 'e1', title: 'T', description: 'D', createdAt: 1 }],
  })
  assert.equal(emitted.at(-1)?.data?.event, 'space.memoryProposals')

  // 4b. Bot saved memories (`layer: 'bot'`): list, query fallback, get, create, update, conflict, readOnly, remove, event.
  const memList = await service.handle(0, 130, {
    action: 'space.memoryList',
    botId: 'bot_alpha',
  })
  assert.equal(memList.enabled, true)
  assert.equal(memList.layer.backendId, 'builtin')
  assert.equal(memList.layer.capabilities.write, true)
  assert.equal(memList.items.length, 2)
  assert.equal(memList.items[0].sourceKind, 'agent')
  assert.equal(memList.items[1].sourceKind, 'plugin')
  assert.equal(memList.items[1].readOnly, true)

  // External PluginMemoryBackendInfo projection uses `.name` (no `.title` property).
  memoryExternalBackend = true
  const memExtList = await service.handle(0, 1301, {
    action: 'space.memoryList',
    botId: 'bot_alpha',
  })
  assert.equal(memExtList.layer.backendId, 'plugin:p1234567890ab:mem0')
  assert.equal(memExtList.layer.backendName, 'Mem0 Cloud')
  assert.equal(memExtList.layer.external, true)
  assert.equal(memExtList.layer.overridden, true)
  assert.equal(memExtList.layer.capabilities.semanticSearch, true)
  memoryExternalBackend = false

  // Older host fallback to `memory.list` when `memory.query` is unsupported.
  failMemoryQuery = true
  const memFallback = await service.handle(0, 131, {
    action: 'space.memoryList',
    botId: 'bot_alpha',
    query: 'checklist',
  })
  assert.equal(memFallback.items.length, 1)
  assert.equal(memFallback.items[0].id, 'release-checklist')
  failMemoryQuery = false

  const memGot = await service.handle(0, 132, {
    action: 'space.memoryGet',
    botId: 'bot_alpha',
    id: 'release-checklist',
  })
  assert.equal(memGot.entry.title, 'Release checklist')

  // Create new Bot memory.
  const memCreated = await service.handle(0, 133, {
    action: 'space.memorySave',
    botId: 'bot_alpha',
    id: null,
    title: 'Deploy notes',
    description: 'Staging first',
    body: 'Deploy to staging before production.',
  })
  assert.equal(memCreated.created, true)
  assert.equal(memCreated.entry.title, 'Deploy notes')

  // Update with matching expectedUpdatedAt succeeds; stale expectedUpdatedAt rejects with conflict.
  const memUpdated = await service.handle(0, 134, {
    action: 'space.memorySave',
    botId: 'bot_alpha',
    id: memCreated.entry.id,
    title: 'Deploy notes v2',
    description: 'Staging then canary',
    body: 'Deploy staging -> canary -> prod.',
    expectedUpdatedAt: memCreated.entry.updatedAt,
  })
  assert.equal(memUpdated.created, false)
  assert.equal(memUpdated.entry.title, 'Deploy notes v2')

  await assert.rejects(
    () =>
      service.handle(0, 135, {
        action: 'space.memorySave',
        botId: 'bot_alpha',
        id: memCreated.entry.id,
        title: 'Stale write',
        description: '',
        body: 'Should conflict',
        expectedUpdatedAt: memCreated.entry.updatedAt,
      }),
    { code: 'conflict' },
  )

  // Read-only memory refuses update and removal.
  await assert.rejects(
    () =>
      service.handle(0, 136, {
        action: 'space.memorySave',
        botId: 'bot_alpha',
        id: 'locked-policy',
        title: 'Override',
        description: '',
        body: 'Nope',
      }),
    { code: 'operation_restricted' },
  )

  // Empty title/body rejected.
  await assert.rejects(
    () =>
      service.handle(0, 137, {
        action: 'space.memorySave',
        botId: 'bot_alpha',
        id: null,
        title: '   ',
        description: '',
        body: 'Body',
      }),
    { code: 'empty_text' },
  )

  // Remove requires confirmed: true.
  await assert.rejects(
    () =>
      service.handle(0, 138, {
        action: 'space.memoryRemove',
        botId: 'bot_alpha',
        id: memCreated.entry.id,
      }),
    { code: 'operation_restricted' },
  )
  const memRemoved = await service.handle(0, 139, {
    action: 'space.memoryRemove',
    botId: 'bot_alpha',
    id: memCreated.entry.id,
    confirmed: true,
    expectedUpdatedAt: memUpdated.entry.updatedAt,
  })
  assert.equal(memRemoved.id, memCreated.entry.id)

  // `memory.changed` for bot layer pushes `space.memoryChanged`.
  service.receive({
    type: 'memory.changed',
    scope: { layer: 'bot', botId: 'bot_alpha' },
  })
  assert.equal(emitted.at(-1)?.data?.event, 'space.memoryChanged')
  assert.equal(emitted.at(-1)?.data?.botId, 'bot_alpha')
  savedMemories.length = 0

  // 5. Tasks list, delivery, retry, moveToFront, moveRequest, archive/unarchive, cleanup, delete, copy, detach.
  const taskSnap = await service.handle(0, 14, { action: 'space.listTasks', botId: 'bot_alpha' })
  assert.equal(taskSnap.requests.length, 4)
  assert.equal(taskSnap.handoffs.length, 1)
  assert.equal(taskSnap.handoffs[0].toBotName, 'Review Owl')
  assert.equal(taskSnap.otherBots.length, 1)
  assert.equal(taskSnap.busyWork, true)
  const delivReq = taskSnap.requests.find((r) => r.id === 'req_delivery')
  assert.equal(delivReq.delivery.needsChoice, true)
  assert.equal(delivReq.delivery.outcomeKind, 'choose')
  assert.equal(delivReq.needsCleanupConfirm, true)

  // Cross-bot request ownership enforcement!
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'space.retryPending',
        botId: 'bot_alpha',
        requestId: 'req_other_bot',
      }),
    { code: 'not_found' },
  )

  const delivered = await service.handle(0, 16, {
    action: 'space.deliveryAction',
    botId: 'bot_alpha',
    requestId: 'req_delivery',
    deliveryAction: 'merge',
  })
  assert.equal(delivered.request.delivery.outcomeKind, 'merged')

  // Cleanup on active/undelivered worktree requires confirmed: true; plain failed request does not.
  await assert.rejects(
    () =>
      service.handle(0, 17, {
        action: 'space.cleanupRequests',
        botId: 'bot_alpha',
        requestIds: ['req_queued'],
      }),
    { code: 'operation_restricted' },
  )
  const cleanedQueued = await service.handle(0, 18, {
    action: 'space.cleanupRequests',
    botId: 'bot_alpha',
    requestIds: ['req_queued'],
    confirmed: true,
  })
  assert.equal(cleanedQueued.requests.length, 1)

  const movedHost = await service.handle(0, 19, {
    action: 'space.moveRequest',
    botId: 'bot_alpha',
    requestId: 'req_waiting_host',
    hostId: 'host_mac_online',
  })
  assert.equal(movedHost.request.targetHostId, 'host_mac_online')

  const movedFront = await service.handle(0, 20, {
    action: 'space.moveToFront',
    botId: 'bot_alpha',
    requestId: 'req_waiting_host',
  })
  assert.equal(movedFront.request.id, 'req_waiting_host')

  const archived = await service.handle(0, 21, {
    action: 'space.archiveRequests',
    botId: 'bot_alpha',
    requestIds: ['req_failed'],
  })
  assert.equal(archived.requests[0].archived, true)

  const unarchived = await service.handle(0, 22, {
    action: 'space.unarchiveRequests',
    botId: 'bot_alpha',
    requestIds: ['req_failed'],
  })
  assert.equal(unarchived.requests[0].archived, false)

  const retried = await service.handle(0, 23, {
    action: 'space.retryPending',
    botId: 'bot_alpha',
    requestId: 'req_failed',
  })
  assert.equal(retried.request.status, 'running')

  // Copy as my session requires confirmed: true.
  await assert.rejects(
    () =>
      service.handle(0, 24, {
        action: 'space.copyAsMySession',
        botId: 'bot_alpha',
        requestId: 'req_delivery',
      }),
    { code: 'operation_restricted' },
  )
  const copied = await service.handle(0, 25, {
    action: 'space.copyAsMySession',
    botId: 'bot_alpha',
    requestId: 'req_delivery',
    confirmed: true,
  })
  assert.equal(copied.sessionId, 'sess_copied_1')

  const detached = await service.handle(0, 26, {
    action: 'space.detachSession',
    botId: 'bot_alpha',
    requestId: 'req_delivery',
  })
  assert.equal(detached.ok, true)

  // Delete requests requires confirmed: true.
  await assert.rejects(
    () =>
      service.handle(0, 27, {
        action: 'space.deleteRequests',
        botId: 'bot_alpha',
        requestIds: ['req_failed'],
      }),
    { code: 'operation_restricted' },
  )
  const deletedReqs = await service.handle(0, 28, {
    action: 'space.deleteRequests',
    botId: 'bot_alpha',
    requestIds: ['req_failed'],
    confirmed: true,
  })
  assert.deepEqual(deletedReqs.deletedRequestIds, ['req_failed'])

  const archDone = await service.handle(0, 29, {
    action: 'space.archiveDone',
    botId: 'bot_alpha',
  })
  assert.equal(archDone.archived, 1)

  // 6. Handoff: bot-to-bot, active user session to bot, and rejecting arbitrary sourceSessionId.
  const handoff1 = await service.handle(0, 30, {
    action: 'space.handoff',
    botId: 'bot_alpha',
    targetBotId: 'bot_beta',
    text: 'Please review the release branch.',
  })
  assert.equal(handoff1.botSessionId, 'sess_handoff_target')
  const handoffCall = calls.find((c) => c.method === 'bots.handoff')
  assert.equal(handoffCall.params.sessionId, 'sess_alpha_main')

  await assert.rejects(
    () =>
      service.handle(0, 31, {
        action: 'space.handoff',
        botId: 'bot_alpha',
        targetBotId: 'bot_beta',
        text: 'Evil handoff',
        sourceSessionId: 'sess_foreign_unowned',
      }),
    { code: 'operation_restricted' },
  )

  // 7. Export Bot (ready + too_large) and Move Home (requires online target + confirmed: true).
  const exported = await service.handle(0, 32, { action: 'space.exportBot', botId: 'bot_alpha' })
  assert.equal(exported.status, 'ready')
  assert.equal(exported.fileName, 'Release Shepherd-2026.zip')
  assert.equal(exported.size, 128)

  exportTooLarge = true
  const exportedBig = await service.handle(0, 33, { action: 'space.exportBot', botId: 'bot_alpha' })
  assert.equal(exportedBig.status, 'too_large')
  exportTooLarge = false

  await assert.rejects(
    () =>
      service.handle(0, 34, {
        action: 'space.moveHome',
        botId: 'bot_alpha',
        hostId: 'host_mac_online',
      }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 35, {
        action: 'space.moveHome',
        botId: 'bot_alpha',
        hostId: 'host_mac_offline',
        confirmed: true,
      }),
    { code: 'conflict' },
  )
  const movedHome = await service.handle(0, 36, {
    action: 'space.moveHome',
    botId: 'bot_alpha',
    hostId: 'host_mac_online',
    confirmed: true,
  })
  assert.equal(movedHome.ok, true)

  // 8. Offline Import (.zip): traversal rejection, symlink skip, secret skip, handle dedup, zero grants.
  const zipBuf = buildTestZip([
    {
      path: 'bot.json',
      deflate: true,
      data: JSON.stringify({
        name: 'Release Shepherd',
        handle: 'alpha', // Collides with botAlpha -> must propose alpha-2!
        description: 'Imported release coordinator',
        agentId: 'codex',
        grants: [{ kind: 'project', hostId: null, path: '/should-not-import', level: 'full' }],
      }),
    },
    { path: 'ROLE.md', deflate: true, data: '# Role\nCoordinate releases safely.' },
    {
      path: 'memory/conventions.md',
      deflate: true,
      data: '---\ntitle: Release checklist\ndescription: Always verify tests\n---\nRun vitest first.',
    },
    {
      path: 'memory/leaked-secret.md',
      data: `My API key is ${SECRET_TOKEN}`,
    },
    { path: '.env', data: `TOKEN=${SECRET_TOKEN}` },
    { path: 'space/checklist.txt', deflate: true, data: '1. Check git status' },
    { path: '../escape.txt', data: 'traversal attempt' },
    { path: 'space/link.txt', data: '/etc/passwd', symlink: true },
  ])

  const preview = await service.handle(0, 37, {
    action: 'space.inspectImport',
    kind: 'zip',
    label: 'release-shepherd.zip',
    base64: zipBuf.toString('base64'),
  })
  assert.equal(preview.proposedHandle, 'alpha-2')
  assert.equal(preview.roleSource, 'ROLE.md')
  assert.equal(preview.memoryCount, 1)
  assert.equal(preview.spaceFileCount, 1)
  assert.equal(preview.traversalRejectedCount, 1)
  assert.equal(preview.skippedSymlinks, 1)
  assert.equal(preview.skippedSecrets.length, 2)
  assert(!JSON.stringify(preview).includes(SECRET_TOKEN))

  // Apply requires confirmed: true.
  await assert.rejects(
    () =>
      service.handle(0, 38, {
        action: 'space.applyImport',
        importId: preview.importId,
        name: preview.proposedName,
        handle: preview.proposedHandle,
      }),
    { code: 'operation_restricted' },
  )

  const applied = await service.handle(0, 39, {
    action: 'space.applyImport',
    importId: preview.importId,
    name: preview.proposedName,
    handle: preview.proposedHandle,
    confirmed: true,
  })
  assert.equal(applied.handle, 'alpha-2')
  assert.equal(applied.memoriesImported, 1)
  assert.equal(applied.filesImported, 1)
  // Verify strictly ZERO silent project grants were passed to bots.create!
  assert.deepEqual(createdDrafts[0].grants, [])
  assert.equal(savedMemories.length, 1)
  assert.equal(savedMemories[0].draft.title, 'Release checklist')

  // Replay of consumed importId must fail with conflict.
  await assert.rejects(
    () =>
      service.handle(0, 40, {
        action: 'space.applyImport',
        importId: preview.importId,
        name: 'Replay',
        handle: 'replay-bot',
        confirmed: true,
      }),
    { code: 'conflict' },
  )

  // Folder import with SOUL.md (no bot.json) falls back to real agent from agents.list.
  const folderPreview = await service.handle(0, 41, {
    action: 'space.inspectImport',
    kind: 'folder',
    label: 'my-helper',
    files: [
      { path: 'SOUL.md', base64: Buffer.from('You are a helpful reviewer.').toString('base64') },
      { path: '../bad.md', base64: Buffer.from('nope').toString('base64') },
    ],
    skippedSymlinks: 2,
  })
  assert.equal(folderPreview.roleSource, 'SOUL.md')
  assert.equal(folderPreview.traversalRejectedCount, 1)
  assert.equal(folderPreview.skippedSymlinks, 2)
  const folderApplied = await service.handle(0, 42, {
    action: 'space.applyImport',
    importId: folderPreview.importId,
    name: folderPreview.proposedName,
    handle: folderPreview.proposedHandle,
    confirmed: true,
  })
  assert.equal(createdDrafts[1].agentId, 'codex')
  assert.deepEqual(createdDrafts[1].grants, [])
  assert.equal(folderApplied.filesImported, 0)

  // 8b. External migration (migration.detect -> migration.scan -> migration.apply, zero host path leaks).
  const detected = await service.handle(0, 421, { action: 'space.migrationDetect' })
  assert.equal(detected.sources.length, 1)
  assert.equal(detected.sources[0].source, 'orca')
  assert(!JSON.stringify(detected).includes('/Users/alice'))

  const scanned = await service.handle(0, 422, { action: 'space.migrationScan', source: 'orca' })
  assert.equal(scanned.bots.length, 1)
  assert.equal(scanned.bots[0].proposedHandle, 'alpha-3')
  assert.equal(scanned.bots[0].routineCount, 1)
  assert.equal(scanned.bots[0].skippedSecretCount, 1)
  assert(!JSON.stringify(scanned).includes('/Users/alice'))

  await assert.rejects(
    () =>
      service.handle(0, 423, {
        action: 'space.migrationApply',
        planId: scanned.planId,
        botId: 'orca_bot_1',
        name: scanned.bots[0].proposedName,
        handle: scanned.bots[0].proposedHandle,
      }),
    { code: 'operation_restricted' },
  )
  const migApplied = await service.handle(0, 424, {
    action: 'space.migrationApply',
    planId: scanned.planId,
    botId: 'orca_bot_1',
    name: scanned.bots[0].proposedName,
    handle: scanned.bots[0].proposedHandle,
    confirmed: true,
  })
  assert.equal(migApplied.botsCreated, 1)
  assert.equal(migApplied.botRoutinesCreatedPaused, 1)

  // 9. Delete Bot requires confirmed: true.
  await assert.rejects(
    () => service.handle(0, 43, { action: 'space.deleteBot', botId: 'bot_alpha' }),
    { code: 'operation_restricted' },
  )
  const deletedBot = await service.handle(0, 44, {
    action: 'space.deleteBot',
    botId: 'bot_alpha',
    keepSessions: true,
    confirmed: true,
  })
  assert.equal(deletedBot.ok, true)

  // 10. Close prevents further calls.
  service.close()
  await assert.rejects(() => service.handle(0, 45, { action: 'space.list', botId: 'bot_beta' }), {
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-bot-space.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveBotSpace(module)
  console.log('Live Bot Space checks passed.')
}
