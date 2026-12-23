// Run alone with `node native/desktop/preview/live-market-import.test.mjs`.
// Synthetic in-memory verification for manual MCP preview/discover/add/manage/discard flows.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_TOKEN = 'sk-manual-mcp-canary-998122'
const BEARER_CANARY = `Bearer ${SECRET_TOKEN}`
const RAW_PASTE_CANARY = 'raw-pasted-secret-snippet-7731'
const LOCAL_FILE_CANARY = '/Users/private/.claude/settings.json'
const PROJECT_PATH_CANARY = '/Users/private/work/secret-repo'
const HOST_ROW_ID_CANARY = 'host-draft-uuid-445566'
const HOST_SOURCE_ID_CANARY = 'deadbeef0123456789abcdef01234567'
const NOTICE_CANARY = 'notice-canary-9911'
const RAW_ERR_CANARY = `EACCES ${LOCAL_FILE_CANARY} token=${SECRET_TOKEN}`

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function assertNoCanaries(value, label) {
  const serialized = JSON.stringify(value)
  for (const [name, canary] of [
    ['SECRET_TOKEN', SECRET_TOKEN],
    ['BEARER_CANARY', BEARER_CANARY],
    ['RAW_PASTE_CANARY', RAW_PASTE_CANARY],
    ['LOCAL_FILE_CANARY', LOCAL_FILE_CANARY],
    ['PROJECT_PATH_CANARY', PROJECT_PATH_CANARY],
    ['HOST_ROW_ID_CANARY', HOST_ROW_ID_CANARY],
    ['HOST_SOURCE_ID_CANARY', HOST_SOURCE_ID_CANARY],
    ['NOTICE_CANARY', NOTICE_CANARY],
    ['RAW_ERR_CANARY', RAW_ERR_CANARY],
    ['user:pass', 'user:pass'],
    ['NODE_OPTIONS', 'NODE_OPTIONS'],
  ]) {
    assert.equal(serialized.includes(canary), false, `${label} leaked ${name}`)
  }
}

export async function verifyLiveMarketImport({ MarketService, MarketMcpImport, PreviewError }) {
  const httpsSpec = {
    type: 'http',
    transport: 'streamable-http',
    url: 'https://mcp.linear.app/mcp',
    headers: [{ name: 'Authorization', input: true, secret: true, required: true }],
  }
  const npxSpec = {
    type: 'stdio',
    command: 'npx',
    args: ['-y', '@modelcontextprotocol/server-github'],
    env: [{ name: 'GITHUB_PERSONAL_ACCESS_TOKEN', input: true, secret: true, required: true }],
  }
  const uvxSpec = {
    type: 'stdio',
    command: 'uvx',
    args: ['mcp-server-fetch'],
    env: [],
  }
  const existingManualServer = {
    id: 'manual:11111111-1111-4111-8111-111111111111',
    name: 'existing-fetch',
    title: 'existing-fetch',
    source: 'manual',
    version: null,
    spec: uvxSpec,
    agents: 'all',
    on: true,
  }
  const nonManualRegistryServer = {
    id: 'io.github.github/github-mcp-server',
    name: 'github-registry',
    title: 'GitHub',
    source: 'registry',
    version: '1.0.0',
    spec: {
      type: 'http',
      transport: 'streamable-http',
      url: 'https://api.githubcopilot.com/mcp/',
      headers: [],
    },
    agents: 'all',
    on: true,
  }

  let storedServers = [
    structuredClone(nonManualRegistryServer),
    structuredClone(existingManualServer),
  ]
  let previewRows = []
  let discoverPayload = { servers: [], errors: [], notice: null }
  let previewGate = null
  let addDelayMs = 0
  let changeDelayMs = 0
  let failAddMcp = false
  let failChangeError = null
  let nextManualSeq = 2
  const rpcCalls = []
  const approvedCalls = []
  const changeCalls = []

  const makeCtx = () => ({
    profile: '/tmp/isolated-mcp-profile',
    locale: () => 'en',
    cloud: () => false,
    emit: () => {},
    session: () => '',
    listed: () => false,
    port: {
      async request(method, params) {
        rpcCalls.push([method, structuredClone(params)])
        switch (method) {
          case 'market.previewMcp':
            if (params?.text === ' ') {
              // Simulate AgentHost deleting mcpDrafts then rejecting blank text.
              throw new Error('Enter a URL, a command, or an MCP configuration.')
            }
            if (previewGate) await previewGate.promise
            return structuredClone(previewRows)
          case 'market.discoverMcp':
            return structuredClone(discoverPayload)
          case 'market.addMcp':
          case 'market.importMcp': {
            if (failAddMcp) throw new Error(RAW_ERR_CANARY)
            assert.equal(params.choices.length, 1)
            const choice = params.choices[0]
            assert.equal(choice.agents, 'all')
            const newId = `manual:00000000-0000-4000-8000-${String(nextManualSeq++).padStart(12, '0')}`
            const matchedRow =
              method === 'market.addMcp'
                ? previewRows.find((r) => r.id === choice.id)
                : discoverPayload.servers.find((r) => r.id === choice.id)
            assert.ok(matchedRow, 'Host must recognize the staged row id')
            storedServers.push({
              id: newId,
              name: choice.name,
              title: choice.name,
              source: 'manual',
              version: null,
              spec: structuredClone(matchedRow.spec),
              agents: 'all',
              on: true,
            })
            return [newId]
          }
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  })

  const makeInstaller = () => ({
    servers() {
      return structuredClone(storedServers)
    },
    async approve(expected, perform) {
      approvedCalls.push(structuredClone(expected))
      if (addDelayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, addDelayMs))
      }
      return await perform()
    },
    async change(expected, operation) {
      changeCalls.push({ expected: structuredClone(expected), operation })
      if (changeDelayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, changeDelayMs))
      }
      if (failChangeError) throw failChangeError
      const idx = storedServers.findIndex((s) => s.id === expected.id)
      if (idx < 0) throw new PreviewError('not_found')
      if (operation === 'remove') {
        storedServers.splice(idx, 1)
      } else {
        storedServers[idx] = { ...storedServers[idx], on: operation === 'enable' }
      }
    },
  })

  // 1. Without mcpInstaller (e.g. remote workspace), all 6 manual MCP actions are restricted.
  const noInstallerService = new MarketService(makeCtx())
  for (const req of [
    { action: 'previewMcp', text: 'https://mcp.linear.app/mcp' },
    { action: 'discoverMcp', confirmed: true },
    { action: 'addMcp', handle: `mcpimp_${'a'.repeat(32)}`, confirmed: true },
    {
      action: 'manageMcp',
      handle: `mcpimp_${'a'.repeat(32)}`,
      operation: 'disable',
      confirmed: true,
    },
    { action: 'manualMcp' },
    { action: 'discardMcp' },
  ]) {
    await assert.rejects(() => noInstallerService.handle(0, 1, req), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
  }
  assert.equal(rpcCalls.length, 0, 'No host RPCs may run when mcpInstaller is absent')
  await noInstallerService.close()

  // 2. Wire validation rejects missing confirmation, arbitrary ids/commands, bad text, extra fields.
  const service = new MarketService(makeCtx(), makeInstaller())
  await assert.rejects(() => service.handle(0, 2, { action: 'discoverMcp' }), {
    code: 'invalid_request',
  })
  await assert.rejects(() => service.handle(0, 3, { action: 'discoverMcp', confirmed: false }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    () => service.handle(0, 4, { action: 'discoverMcp', confirmed: true, path: '/etc/passwd' }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () => service.handle(0, 5, { action: 'addMcp', handle: 'manual:arbitrary', confirmed: true }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'addMcp',
        handle: `mcpimp_${'a'.repeat(32)}`,
        confirmed: true,
        command: 'rm -rf /',
      }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 7, {
        action: 'manageMcp',
        handle: `mcpimp_${'a'.repeat(32)}`,
        operation: 'exec',
        confirmed: true,
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(() => service.handle(0, 8, { action: 'previewMcp', text: '   \n\t ' }), {
    code: 'empty_text',
  })
  await assert.rejects(
    () => service.handle(0, 9, { action: 'previewMcp', text: 'a'.repeat(131_073) }),
    { code: 'text_too_long' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'previewMcp',
        text: 'https://mcp.linear.app/mcp\u200b',
      }),
    { code: 'invalid_request' },
  )
  assert.equal(rpcCalls.length, 0, 'Invalid requests must never reach AgentHost')

  // 3. Preview paste -> Add single server: checks expected arg, agents:'all', secret counts, no leaks.
  previewRows = [
    {
      id: HOST_ROW_ID_CANARY,
      name: 'linear',
      spec: httpsSpec,
      sources: [{ id: HOST_ROW_ID_CANARY, path: '', name: 'linear', keys: ['Authorization'] }],
      differentKeys: [],
      existing: [],
      nameConflict: false,
      isNew: false,
    },
    {
      id: 'host-draft-npx-2',
      name: 'github',
      spec: npxSpec,
      sources: [
        {
          id: 'host-draft-npx-2',
          path: '',
          name: 'github',
          keys: ['GITHUB_PERSONAL_ACCESS_TOKEN'],
        },
      ],
      differentKeys: [],
      existing: [],
      nameConflict: false,
      isNew: false,
    },
  ]
  const previewRes = await service.handle(0, 11, {
    action: 'previewMcp',
    text: `{"mcpServers":{"linear":{"url":"https://mcp.linear.app/mcp","headers":{"Authorization":"${BEARER_CANARY}"}},"note":"${RAW_PASTE_CANARY}"}}`,
  })
  assertNoCanaries(previewRes, 'previewMcp response')
  assert.equal(previewRes.action, 'mcpImport')
  assert.equal(previewRes.mode, 'preview')
  assert.equal(previewRes.errors, 0)
  assert.equal(previewRes.rows.length, 2)
  assert.match(previewRes.rows[0].handle, /^mcpimp_[0-9a-f]{32}$/)
  assert.equal(previewRes.rows[0].name, 'linear')
  assert.equal(previewRes.rows[0].transport, 'http')
  assert.equal(previewRes.rows[0].target, 'https://mcp.linear.app/mcp')
  assert.equal(previewRes.rows[0].on, false)
  assert.equal(previewRes.rows[0].secretCount, 1)
  assert.equal(previewRes.rows[0].blocked, undefined)
  assert.equal(previewRes.rows[1].transport, 'stdio')
  assert.ok(previewRes.rows[1].target.includes('npx'))
  assert.equal(previewRes.rows[1].secretCount, 1)

  const linearHandle = previewRes.rows[0].handle
  const siblingHandle = previewRes.rows[1].handle

  // Cross-use: import handle must be rejected by manageMcp.
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'manageMcp',
        handle: linearHandle,
        operation: 'disable',
        confirmed: true,
      }),
    { code: 'not_found' },
  )

  // Confirm addMcp -> calls approve with exact { name, spec } and market.addMcp with single choice + agents:'all'.
  rpcCalls.length = 0
  approvedCalls.length = 0
  const addedRes = await service.handle(0, 13, {
    action: 'addMcp',
    handle: linearHandle,
    confirmed: true,
  })
  assertNoCanaries(addedRes, 'addMcp response')
  assert.equal(addedRes.action, 'mcpImport')
  assert.equal(addedRes.mode, 'installed')
  assert.equal(addedRes.errors, 0)
  assert.deepEqual(approvedCalls, [{ name: 'linear', spec: httpsSpec }])
  assert.deepEqual(rpcCalls, [
    ['market.addMcp', { choices: [{ id: HOST_ROW_ID_CANARY, name: 'linear', agents: 'all' }] }],
  ])
  // Only manual servers are returned (registry server excluded), including existing + newly added.
  assert.deepEqual(
    addedRes.rows.map((r) => r.name),
    ['existing-fetch', 'linear'],
  )
  assert.equal(addedRes.rows[1].on, true)
  assert.equal(addedRes.rows[1].secretCount, 1)

  // One-shot enforcement: replaying consumed handle or sibling handle fails with not_found.
  await assert.rejects(
    () => service.handle(0, 14, { action: 'addMcp', handle: linearHandle, confirmed: true }),
    { code: 'not_found' },
  )
  await assert.rejects(
    () => service.handle(0, 15, { action: 'addMcp', handle: siblingHandle, confirmed: true }),
    { code: 'not_found' },
  )

  // 4. Explicit discoverMcp: blocks project, multi-source, sensitive env/url/args, unsupported, conflict.
  discoverPayload = {
    notice: NOTICE_CANARY,
    errors: [
      { source: { path: LOCAL_FILE_CANARY, agentId: 'claude-code' }, reason: 'invalid-json' },
      { source: { path: PROJECT_PATH_CANARY, project: PROJECT_PATH_CANARY }, reason: 'permission' },
    ],
    servers: [
      {
        id: 'disc-safe-npx',
        name: 'github',
        spec: npxSpec,
        sources: [
          {
            id: HOST_SOURCE_ID_CANARY,
            path: LOCAL_FILE_CANARY,
            agentId: 'claude-code',
            name: 'github',
            keys: ['GITHUB_PERSONAL_ACCESS_TOKEN'],
            spec: npxSpec,
          },
        ],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
      {
        id: 'disc-project',
        name: 'proj-server',
        spec: { type: 'stdio', command: 'uvx', args: ['mcp-server-time'], env: [] },
        sources: [
          {
            id: 'src-proj-1',
            path: `${PROJECT_PATH_CANARY}/.mcp.json`,
            project: PROJECT_PATH_CANARY,
            name: 'proj-server',
            keys: [],
          },
        ],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
      {
        id: 'disc-multi-source',
        name: 'multi-server',
        spec: { type: 'stdio', command: 'uvx', args: ['mcp-server-git'], env: [] },
        sources: [
          {
            id: 'src-a',
            path: LOCAL_FILE_CANARY,
            agentId: 'claude-code',
            name: 'multi-server',
            keys: [],
          },
          {
            id: 'src-b',
            path: '/tmp/codex.toml',
            agentId: 'codex',
            name: 'multi-server',
            keys: [],
          },
        ],
        differentKeys: ['API_KEY'],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
      {
        id: 'disc-proxy-env',
        name: 'proxy-env',
        spec: {
          type: 'stdio',
          command: 'cmd',
          args: ['/c', 'npx', '-y', '@modelcontextprotocol/server-memory'],
          env: [{ name: 'HTTP_PROXY', value: 'http://127.0.0.1:7890' }],
        },
        sources: [
          { id: 'src-env', path: LOCAL_FILE_CANARY, name: 'proxy-env', keys: ['HTTP_PROXY'] },
        ],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
      {
        id: 'disc-cred-url',
        name: 'cred-http',
        spec: {
          type: 'http',
          transport: 'streamable-http',
          url: `https://user:pass@mcp.example.com/mcp?token=${SECRET_TOKEN}`,
          headers: [],
        },
        sources: [{ id: 'src-cred', path: LOCAL_FILE_CANARY, name: 'cred-http', keys: [] }],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
      {
        id: 'disc-conflict',
        name: 'linear',
        spec: httpsSpec,
        sources: [
          { id: 'src-conf', path: LOCAL_FILE_CANARY, name: 'linear', keys: ['Authorization'] },
        ],
        differentKeys: [],
        existing: ['manual:existing'],
        nameConflict: true,
        isNew: false,
      },
      {
        id: 'disc-unsupported-cmd',
        name: 'bad-scheme',
        spec: {
          type: 'http',
          transport: 'streamable-http',
          url: 'file:///etc/passwd',
          headers: [],
        },
        sources: [{ id: 'src-sh', path: LOCAL_FILE_CANARY, name: 'bad-scheme', keys: [] }],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
    ],
  }

  rpcCalls.length = 0
  const discRes = await service.handle(0, 16, { action: 'discoverMcp', confirmed: true })
  assertNoCanaries(discRes, 'discoverMcp response')
  assert.equal(discRes.action, 'mcpImport')
  assert.equal(discRes.mode, 'discovered')
  assert.equal(discRes.errors, 2)
  assert.equal(discRes.rows.length, 7)

  const byName = new Map(discRes.rows.map((r) => [r.name, r]))
  assert.equal(byName.get('github').blocked, undefined)
  assert.equal(byName.get('proxy-env').blocked, undefined)
  assert.equal(byName.get('proj-server').blocked, 'ambiguous')
  assert.equal(byName.get('proj-server').target, '')
  assert.equal(byName.get('multi-server').blocked, 'ambiguous')
  assert.equal(byName.get('multi-server').target, '')
  assert.equal(byName.get('cred-http').blocked, 'sensitive')
  assert.equal(byName.get('cred-http').target, '')
  assert.equal(byName.get('linear').blocked, 'conflict')
  assert.equal(byName.get('bad-scheme').blocked, 'unsupported')
  assert.equal(byName.get('bad-scheme').target, '')

  // Clicking any blocked row must fail with operation_restricted and never touch approve/importMcp.
  rpcCalls.length = 0
  approvedCalls.length = 0
  for (const blockedName of ['proj-server', 'multi-server', 'cred-http', 'linear', 'bad-scheme']) {
    await assert.rejects(
      () =>
        service.handle(0, 17, {
          action: 'addMcp',
          handle: byName.get(blockedName).handle,
          confirmed: true,
        }),
      { code: 'operation_restricted' },
    )
  }
  assert.equal(rpcCalls.length, 0)
  assert.equal(approvedCalls.length, 0)

  // Adding the single safe discovered row uses market.importMcp with exact sourceId and agents:'all'.
  const importedRes = await service.handle(0, 18, {
    action: 'addMcp',
    handle: byName.get('github').handle,
    confirmed: true,
  })
  assertNoCanaries(importedRes, 'importMcp response')
  assert.equal(importedRes.mode, 'installed')
  assert.deepEqual(approvedCalls, [{ name: 'github', spec: npxSpec }])
  assert.deepEqual(rpcCalls, [
    [
      'market.importMcp',
      {
        choices: [
          {
            id: 'disc-safe-npx',
            sourceId: HOST_SOURCE_ID_CANARY,
            name: 'github',
            agents: 'all',
          },
        ],
      },
    ],
  ])
  assert.deepEqual(
    importedRes.rows.map((r) => r.name),
    ['existing-fetch', 'linear', 'github'],
  )

  // 5. manualMcp + manageMcp (disable/enable/remove) passes exact old MarketServer row to change().
  const manualRes = await service.handle(0, 19, { action: 'manualMcp' })
  assertNoCanaries(manualRes, 'manualMcp response')
  assert.equal(manualRes.mode, 'installed')
  assert.equal(manualRes.rows.length, 3)
  for (const row of manualRes.rows) {
    assert.equal(row.serverId, storedServers.find((server) => server.name === row.name).id)
  }

  const linearManageHandle = manualRes.rows.find((r) => r.name === 'linear').handle
  const expectedBeforeDisable = storedServers.find((s) => s.name === 'linear')
  changeCalls.length = 0
  const disabledRes = await service.handle(0, 20, {
    action: 'manageMcp',
    handle: linearManageHandle,
    operation: 'disable',
    confirmed: true,
  })
  assertNoCanaries(disabledRes, 'manageMcp disable response')
  assert.equal(disabledRes.mode, 'changed')
  assert.deepEqual(changeCalls, [{ expected: expectedBeforeDisable, operation: 'disable' }])
  assert.equal(disabledRes.rows.find((r) => r.name === 'linear').on, false)

  // Replaying consumed manage handle fails with not_found.
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'manageMcp',
        handle: linearManageHandle,
        operation: 'enable',
        confirmed: true,
      }),
    { code: 'not_found' },
  )

  // Conflict error from installer.change propagates precisely as PreviewError('conflict').
  failChangeError = new PreviewError('conflict')
  const freshLinearHandle = disabledRes.rows.find((r) => r.name === 'linear').handle
  await assert.rejects(
    () =>
      service.handle(0, 22, {
        action: 'manageMcp',
        handle: freshLinearHandle,
        operation: 'remove',
        confirmed: true,
      }),
    { code: 'conflict' },
  )
  failChangeError = null

  // Remove succeeds with a fresh manualMcp handle and returns remaining manual rows.
  const refreshedManual = await service.handle(0, 23, { action: 'manualMcp' })
  const removeHandle = refreshedManual.rows.find((r) => r.name === 'linear').handle
  const removedRes = await service.handle(0, 24, {
    action: 'manageMcp',
    handle: removeHandle,
    operation: 'remove',
    confirmed: true,
  })
  assert.equal(removedRes.mode, 'changed')
  assert.deepEqual(
    removedRes.rows.map((r) => r.name),
    ['existing-fetch', 'github'],
  )

  // 6. Row binding: handles cannot be confirmed across rows; switching rows clears old snapshots + draft.
  previewRows = [
    {
      id: 'draft-row-bound-1',
      name: 'linear',
      spec: httpsSpec,
      sources: [{ id: 'draft-row-bound-1', path: '', name: 'linear', keys: ['Authorization'] }],
      differentKeys: [],
      existing: [],
      nameConflict: false,
      isNew: false,
    },
  ]
  const row0Preview = await service.handle(0, 25, {
    action: 'previewMcp',
    text: 'https://mcp.linear.app/mcp',
  })
  const row0ImportHandle = row0Preview.rows[0].handle

  // Cross-row addMcp confirmation (staged on row 0, submitted on row 1) is rejected and clears draft.
  rpcCalls.length = 0
  approvedCalls.length = 0
  await assert.rejects(
    () => service.handle(1, 26, { action: 'addMcp', handle: row0ImportHandle, confirmed: true }),
    { code: 'not_found' },
  )
  assert.equal(approvedCalls.length, 0)
  assert.deepEqual(rpcCalls, [['market.previewMcp', { text: ' ' }]])
  // Old row 0 handle is also invalidated after cross-row switch.
  await assert.rejects(
    () => service.handle(0, 27, { action: 'addMcp', handle: row0ImportHandle, confirmed: true }),
    { code: 'not_found' },
  )

  // Cross-row manageMcp confirmation (listed on row 0, submitted on row 1) is rejected without calling change().
  const row0Manual = await service.handle(0, 28, { action: 'manualMcp' })
  const row0ManageHandle = row0Manual.rows[0].handle
  changeCalls.length = 0
  await assert.rejects(
    () =>
      service.handle(1, 29, {
        action: 'manageMcp',
        handle: row0ManageHandle,
        operation: 'disable',
        confirmed: true,
      }),
    { code: 'not_found' },
  )
  assert.equal(changeCalls.length, 0)
  await assert.rejects(
    () =>
      service.handle(0, 30, {
        action: 'manageMcp',
        handle: row0ManageHandle,
        operation: 'disable',
        confirmed: true,
      }),
    { code: 'not_found' },
  )

  // Switching rows via manualMcp(row 1) clears row 0 preview snapshot and upstream host draft.
  const row0Preview2 = await service.handle(0, 31, {
    action: 'previewMcp',
    text: 'https://mcp.linear.app/mcp',
  })
  rpcCalls.length = 0
  await service.handle(1, 32, { action: 'manualMcp' })
  assert.deepEqual(rpcCalls, [['market.previewMcp', { text: ' ' }]])
  await assert.rejects(
    () =>
      service.handle(0, 33, {
        action: 'addMcp',
        handle: row0Preview2.rows[0].handle,
        confirmed: true,
      }),
    { code: 'not_found' },
  )

  // 7. Discard clears staged import + manage handles and clears upstream host paste draft.
  const stagedForDiscard = await service.handle(0, 34, {
    action: 'previewMcp',
    text: 'https://mcp.linear.app/mcp',
  })
  const discardHandle = stagedForDiscard.rows[0].handle
  const manualBeforeDiscard = await service.handle(0, 35, { action: 'manualMcp' })
  const manageHandleBeforeDiscard = manualBeforeDiscard.rows[0].handle

  rpcCalls.length = 0
  const discardedRes = await service.handle(0, 36, { action: 'discardMcp' })
  assert.deepEqual(discardedRes, {
    action: 'mcpImport',
    mode: 'discarded',
    rows: [],
    errors: 0,
  })
  assert.deepEqual(rpcCalls, [['market.previewMcp', { text: ' ' }]])
  await assert.rejects(
    () => service.handle(0, 37, { action: 'addMcp', handle: discardHandle, confirmed: true }),
    { code: 'not_found' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 38, {
        action: 'manageMcp',
        handle: manageHandleBeforeDiscard,
        operation: 'disable',
        confirmed: true,
      }),
    { code: 'not_found' },
  )

  // 8. Close clears upstream host paste draft cleanly.
  await service.handle(0, 39, { action: 'previewMcp', text: 'https://mcp.linear.app/mcp' })
  rpcCalls.length = 0
  await service.close()
  assert.deepEqual(rpcCalls, [['market.previewMcp', { text: ' ' }]])

  // 9. Expiry, concurrency, read-only timeout vs write transaction completion, and TOCTOU checks.
  let clock = 1_000_000
  const timedImport = new MarketMcpImport(makeCtx(), makeInstaller(), {
    sessionTtlMs: 500,
    rpcTimeoutMs: 40,
    now: () => clock,
  })

  // Expiry: handle expires after TTL and clears upstream draft (even via subsequent manualMcp).
  const expPreview = await timedImport.previewMcp(0, 'https://mcp.linear.app/mcp')
  const expHandle = expPreview.rows[0].handle
  clock += 600
  rpcCalls.length = 0
  await assert.rejects(() => timedImport.addMcp(0, expHandle), { code: 'not_found' })
  assert.deepEqual(rpcCalls, [['market.previewMcp', { text: ' ' }]])

  // TOCTOU: if same server is added to library between preview and addMcp, reject with conflict.
  const toctouPreview = await timedImport.previewMcp(0, 'https://mcp.linear.app/mcp')
  const toctouHandle = toctouPreview.rows[0].handle
  storedServers.push({
    id: 'manual:99999999-9999-4999-8999-999999999999',
    name: 'linear',
    title: 'linear',
    source: 'manual',
    version: null,
    spec: httpsSpec,
    agents: 'all',
    on: true,
  })
  approvedCalls.length = 0
  await assert.rejects(() => timedImport.addMcp(0, toctouHandle), { code: 'conflict' })
  assert.equal(approvedCalls.length, 0)
  storedServers = storedServers.filter((s) => s.name !== 'linear')

  // TOCTOU on manageMcp: external row mutation fails pre-commit with conflict without calling change().
  const manageSnap = await timedImport.manualMcp(0)
  const mutateHandle = manageSnap.rows.find((r) => r.name === 'existing-fetch').handle
  const origExisting = storedServers.find((s) => s.name === 'existing-fetch')
  origExisting.on = false
  changeCalls.length = 0
  await assert.rejects(() => timedImport.manageMcp(0, mutateHandle, 'disable'), {
    code: 'conflict',
  })
  assert.equal(changeCalls.length, 0)
  origExisting.on = true

  // Concurrency guard + read-only previewMcp timeout guard.
  previewGate = deferred()
  const inflight = timedImport.previewMcp(0, 'https://mcp.linear.app/mcp')
  await assert.rejects(() => timedImport.previewMcp(0, 'https://mcp.linear.app/mcp'), {
    code: 'session_busy',
  })
  await assert.rejects(() => inflight, { code: 'request_failed' })
  previewGate.resolve()
  previewGate = null
  await timedImport.discardMcp(0)

  // Write transactions (addMcp & manageMcp) must NOT fail early via outer rpcTimeoutMs race.
  const slowAddPreview = await timedImport.previewMcp(0, 'https://mcp.linear.app/mcp')
  addDelayMs = 80
  const slowAdded = await timedImport.addMcp(0, slowAddPreview.rows[0].handle)
  addDelayMs = 0
  assert.equal(slowAdded.mode, 'installed')
  assert.ok(slowAdded.rows.some((r) => r.name === 'linear'))

  const slowManageHandle = slowAdded.rows.find((r) => r.name === 'linear').handle
  changeDelayMs = 80
  const slowChanged = await timedImport.manageMcp(0, slowManageHandle, 'remove')
  changeDelayMs = 0
  assert.equal(slowChanged.mode, 'changed')
  assert.equal(
    slowChanged.rows.some((r) => r.name === 'linear'),
    false,
  )

  // Failed addMcp scrubs raw error message and clears host draft.
  const failPreview = await timedImport.previewMcp(0, 'https://mcp.linear.app/mcp')
  failAddMcp = true
  rpcCalls.length = 0
  await assert.rejects(
    () => timedImport.addMcp(0, failPreview.rows[0].handle),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assertNoCanaries(err.message, 'failed addMcp error')
      return true
    },
  )
  assert.ok(
    rpcCalls.some(([m, p]) => m === 'market.previewMcp' && p?.text === ' '),
    'Failed addMcp must clear upstream paste draft',
  )
  failAddMcp = false

  // 5b. Non-npx/uvx commands (node, python3, docker, uv) are allowed in preview/discover/add/manage
  //     while raw shell one-liners remain blocked.
  {
    const savedPreviewRows = previewRows
    const nodeSpec = {
      type: 'stdio',
      command: 'node',
      args: ['dist/mcp-server.js', '--stdio'],
      env: [],
    }
    const dockerSpec = {
      type: 'stdio',
      command: 'docker',
      args: ['run', '-i', '--rm', 'mcp/postgres'],
      env: [],
    }
    previewRows = [
      {
        id: 'draft-node-1',
        name: 'localnode',
        spec: nodeSpec,
        sources: [{ id: 'draft-node-1', path: '', name: 'localnode', keys: [] }],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
      {
        id: 'draft-docker-2',
        name: 'pgdocker',
        spec: dockerSpec,
        sources: [{ id: 'draft-docker-2', path: '', name: 'pgdocker', keys: [] }],
        differentKeys: [],
        existing: [],
        nameConflict: false,
        isNew: true,
      },
    ]
    const nonNpxPreview = await timedImport.previewMcp(0, 'node dist/mcp-server.js --stdio')
    assert.equal(nonNpxPreview.rows.length, 2)
    assert.equal(nonNpxPreview.rows[0].blocked, undefined)
    assert.equal(nonNpxPreview.rows[0].transport, 'stdio')
    assert.ok(nonNpxPreview.rows[0].target.includes('node'))
    assert.equal(nonNpxPreview.rows[1].blocked, undefined)
    assert.ok(nonNpxPreview.rows[1].target.includes('docker'))

    const addedNode = await timedImport.addMcp(0, nonNpxPreview.rows[0].handle)
    const nodeRow = addedNode.rows.find((r) => r.name === 'localnode')
    assert.ok(nodeRow)
    assert.equal(nodeRow.blocked, undefined)
    assert.equal(nodeRow.on, true)
    const removedNode = await timedImport.manageMcp(0, nodeRow.handle, 'remove')
    assert.equal(
      removedNode.rows.some((r) => r.name === 'localnode'),
      false,
    )
    previewRows = savedPreviewRows
  }

  // 5c. Remote host import/manage via options.remoteAdmin works without local LiveMcpInstall.
  {
    let remoteServers = []
    const remoteSpec = {
      type: 'http',
      transport: 'streamable-http',
      url: 'https://remote-mcp.example.com/mcp',
      headers: [{ name: 'X-Tenant', value: 'acme' }],
    }
    const remoteId = 'manual:99999999-9999-4999-8999-999999999999'
    const remoteCtx = {
      port: {
        async request(method) {
          if (method === 'market.previewMcp') {
            return [
              {
                id: 'rem-draft-1',
                name: 'remotedocs',
                spec: remoteSpec,
                sources: [{ id: 'rem-draft-1', path: '', name: 'remotedocs', keys: [] }],
                differentKeys: [],
                existing: [],
                nameConflict: false,
                isNew: true,
              },
            ]
          }
          if (method === 'market.addMcp') {
            remoteServers.push({
              id: remoteId,
              name: 'remotedocs',
              title: 'remotedocs',
              source: 'manual',
              version: null,
              spec: structuredClone(remoteSpec),
              agents: 'all',
              on: true,
            })
            return [remoteId]
          }
          throw new Error(`Unexpected remote RPC: ${method}`)
        },
      },
    }
    const remoteImport = new MarketMcpImport(remoteCtx, undefined, {
      remoteAdmin: {
        async getSettings() {
          return { marketplace: { mcp: structuredClone(remoteServers), skills: [] } }
        },
        async updateSettings(patch) {
          if (patch.marketplace?.mcpEdit?.put) {
            for (const item of patch.marketplace.mcpEdit.put) {
              const i = remoteServers.findIndex((s) => s.id === item.id)
              if (i >= 0) remoteServers[i] = structuredClone(item)
              else remoteServers.push(structuredClone(item))
            }
          }
          if (patch.marketplace?.mcpEdit?.remove) {
            const rm = new Set(patch.marketplace.mcpEdit.remove)
            remoteServers = remoteServers.filter((s) => !rm.has(s.id))
          }
          return { marketplace: { mcp: structuredClone(remoteServers), skills: [] } }
        },
      },
    })
    const remPrev = await remoteImport.previewMcp(0, 'https://remote-mcp.example.com/mcp')
    assert.equal(remPrev.rows.length, 1)
    assert.equal(remPrev.rows[0].blocked, undefined)
    const remAdded = await remoteImport.addMcp(0, remPrev.rows[0].handle)
    assert.equal(remAdded.rows.length, 1)
    assert.equal(remAdded.rows[0].on, true)
    const remDisabled = await remoteImport.manageMcp(0, remAdded.rows[0].handle, 'disable')
    assert.equal(remDisabled.rows[0].on, false)
    const remRemoved = await remoteImport.manageMcp(0, remDisabled.rows[0].handle, 'remove')
    assert.equal(remRemoved.rows.length, 0)
    await remoteImport.close()
  }

  // Closing mid-commit still returns accurate landed rows without false error, and leaves no staged handles.
  const closingPreview = await timedImport.previewMcp(0, 'https://mcp.linear.app/mcp')
  addDelayMs = 40
  const commitPromise = timedImport.addMcp(0, closingPreview.rows[0].handle)
  await timedImport.close()
  const landedWhileClosing = await commitPromise
  addDelayMs = 0
  assert.equal(landedWhileClosing.mode, 'installed')
  assert.ok(landedWhileClosing.rows.some((r) => r.name === 'linear'))
  await assert.rejects(
    () => timedImport.manageMcp(0, landedWhileClosing.rows[0].handle, 'disable'),
    { code: 'request_failed' },
  )
}

if (import.meta.main) {
  const { createServer } = await import('vite')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const [marketMod, importMod, protoMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-import.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'protocol.ts')),
    ])
    await verifyLiveMarketImport({
      MarketService: marketMod.MarketService,
      MarketMcpImport: importMod.MarketMcpImport,
      PreviewError: protoMod.PreviewError,
    })
    console.log('Live market import checks passed.')
  } finally {
    await server.close()
  }
}
