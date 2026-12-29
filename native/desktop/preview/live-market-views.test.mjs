// Run alone with `node native/desktop/preview/live-market-views.test.mjs`.
// Mock-only verification for MarketViews (`views.*` actions, context forwarding,
// slots/badges, picture hash caching, input validation, secret isolation, and host events).
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const PLUGIN_A = 'p0123456789ab'
const PLUGIN_B = 'pfedcba987654'
const SECRET_CANARY = 'sk-plugin-secret-canary-9988'
const VALID_PNG_DATA =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='

function makeInstalledPlugin(overrides = {}) {
  return {
    id: PLUGIN_A,
    source: { kind: 'local', path: '/Users/secret/dev/my-plugin' },
    development: true,
    enabled: true,
    installedAt: 1_700_000_000_000,
    updatedAt: 1_700_000_100_000,
    revision: '1.2.0',
    origin: '@acme/tracker',
    contents: {
      name: 'tracker',
      title: 'Issue Tracker',
      description: 'Browse and triage issues',
      version: '1.2.0',
      author: 'Acme',
      homepage: null,
      repository: null,
      license: 'MIT',
      titles: { en: 'Issue Tracker', 'zh-CN': '问题追踪' },
      descriptions: { en: 'Browse and triage issues', 'zh-CN': '浏览与处理问题' },
      kettu: null,
      icon: null,
      skills: [],
      servers: [],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: { entry: 'index.js', api: 1 },
      permissions: ['sessions.summary'],
      events: [],
      settings: [
        {
          key: 'apiToken',
          type: 'secret',
          title: 'API Token',
          titles: { en: 'API Token', 'zh-CN': 'API 令牌' },
          required: true,
        },
        {
          key: 'workspace',
          type: 'string',
          title: 'Workspace',
          default: 'default',
        },
      ],
      tools: [],
      views: [
        {
          id: 'issues',
          kind: 'list',
          title: { en: 'Issues', 'zh-CN': '问题列表' },
          description: { en: 'Open issues', 'zh-CN': '打开的问题' },
          icon: 'bug',
          pane: true,
        },
        {
          id: 'dashboard',
          kind: 'page',
          title: { en: 'Dashboard', 'zh-CN': '仪表盘' },
          icon: 'chart',
          page: true,
        },
        {
          id: 'custom-board',
          kind: 'custom',
          title: { en: 'Custom Board', 'zh-CN': '自定义看板' },
          icon: 'sparkles',
          fallback: 'issues',
        },
      ],
      actions: [
        {
          id: 'create-issue',
          title: { en: 'Create issue', 'zh-CN': '新建问题' },
          description: { en: 'Open issue form', 'zh-CN': '打开新建表单' },
          icon: 'plus',
        },
      ],
      slots: [
        {
          slot: 'sidebar.page',
          id: 'main-page',
          title: { en: 'Tracker', 'zh-CN': '追踪页' },
          icon: 'bug',
          view: 'dashboard',
        },
        {
          slot: 'statusbar.item',
          id: 'open-count',
          title: { en: 'Open count', 'zh-CN': '未关闭数' },
          icon: 'flag',
        },
      ],
      mentions: [],
      links: [],
      hooks: false,
      warnings: [],
    },
    kept: { skills: [], servers: [], workflows: [] },
    previous: null,
    held: null,
    updateError: null,
    values: { workspace: 'eng', rawSecretLike: SECRET_CANARY },
    secretsSet: ['apiToken'],
    scriptState: 'active',
    status: 'Signed in as @dev',
    ...overrides,
  }
}

export async function verifyLiveMarketViews({
  MarketViews,
  isMarketViewsAction,
  PreviewError,
  PortRequestError,
}) {
  assert.equal(isMarketViewsAction('views.list'), true)
  assert.equal(isMarketViewsAction('views.data'), true)
  assert.equal(isMarketViewsAction('views.slotRun'), true)
  assert.equal(isMarketViewsAction('overview'), false)
  assert.equal(isMarketViewsAction(123), false)

  let locale = 'zh-CN'
  let activeSessionId = 'sess-42'
  const listedSessions = new Set(['sess-42'])
  const validProjects = new Set(['/workspace/app'])
  const rpcCalls = []
  const emitted = []
  const plugins = [
    makeInstalledPlugin(),
    makeInstalledPlugin({
      id: PLUGIN_B,
      secretsSet: [],
      contents: {
        ...makeInstalledPlugin().contents,
        name: 'needs-setup',
        title: 'Needs Setup',
        titles: { en: 'Needs Setup', 'zh-CN': '待配置插件' },
        views: [{ id: 'home', kind: 'detail', title: { en: 'Home', 'zh-CN': '首页' } }],
        actions: [],
        slots: [],
      },
    }),
  ]
  const pendingAsks = [
    {
      requestId: 'req-001',
      pluginId: PLUGIN_A,
      pluginName: 'tracker',
      pluginTitle: 'Issue Tracker',
      pluginIcon: null,
      path: '/workspace/mirror',
      folderName: 'mirror',
      name: 'Mirror Repo',
      customName: true,
      reason: 'Needed for issue indexing',
      hostName: 'Local Mac',
      expiresAt: 1_800_000_000_000,
    },
  ]

  let viewDataHandler = async () => ({
    ok: true,
    view: {
      kind: 'list',
      scope: ['eng', 'Open'],
      rows: [
        {
          id: 'row-1',
          title: 'Fix crash on startup',
          subtitle: 'src/main.rs',
          mono: true,
          badges: [{ text: 'P1', tone: 'danger' }],
          actions: [
            { id: 'open', label: 'Inspect', open: { view: 'dashboard', params: { id: '1' } } },
          ],
        },
      ],
    },
  })

  const viewActionHandler = async () => ({
    ok: true,
    notice: 'Issue updated',
    open: { view: 'issues', params: { filter: 'mine' } },
  })

  const actionRunHandler = async () => ({
    ok: true,
    notice: 'Action triggered',
    open: { view: 'issues' },
  })

  const slotRunHandler = async () => ({
    ok: true,
    notice: 'Slot executed',
    open: { view: 'dashboard' },
  })

  const slotItemsHandler = async () => ({
    ok: true,
    items: [{ id: 'open', text: '3 open', tone: 'info' }],
    refreshSeconds: 30,
  })

  let answerProjectAddHandler = async () => undefined
  let frameSayHandler = async () => ({ ok: true })
  const closedFrames = []
  const loggedFrames = []

  const ctx = {
    profile: '/mock/profile',
    locale: () => locale,
    cloud: () => false,
    emit(id, data) {
      emitted.push({ id, data })
    },
    session(rowId) {
      if (rowId === 0 && activeSessionId) return activeSessionId
      throw new PreviewError('session_not_started')
    },
    listed(sessionId) {
      return listedSessions.has(sessionId)
    },
    project(raw) {
      if (typeof raw === 'string' && validProjects.has(raw)) return raw
      throw new PreviewError('invalid_path')
    },
    port: {
      async request(method, params) {
        rpcCalls.push([method, params])
        switch (method) {
          case 'plugins.list':
            return { plugins }
          case 'plugins.badges':
            return { badges: { [PLUGIN_A]: { 'main-page': 5 } } }
          case 'plugins.pendingProjectAdds':
            return { asks: pendingAsks }
          case 'plugins.viewData':
            return await viewDataHandler(params)
          case 'plugins.viewAction':
            return await viewActionHandler(params)
          case 'plugins.actionRun':
            return await actionRunHandler(params)
          case 'plugins.slotSearch':
            return { ok: true, rows: [{ id: 'issue-1', title: params.query }] }
          case 'plugins.slotExport':
            return {
              ok: true,
              name: params.title + '.txt',
              content: [{ text: params.text }, { base64: 'QQ==' }],
            }
          case 'plugins.slotRun':
            return await slotRunHandler(params)
          case 'plugins.slotItems':
            return await slotItemsHandler(params)
          case 'plugins.answerProjectAdd':
            return await answerProjectAddHandler(params)
          case 'plugins.frameOpen':
            return undefined
          case 'plugins.frameSay':
            return await frameSayHandler(params)
          case 'plugins.frameLog':
            loggedFrames.push(params)
            return undefined
          case 'plugins.frameClose':
            closedFrames.push(params.frame)
            return undefined
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const service = new MarketViews(ctx)

  // 1. views.list localizes titles/descriptions, exposes views/actions/slots/badges, and strips secrets/source paths.
  const listZh = await service.handle(0, 1, { action: 'views.list' })
  assert.equal(listZh.action, 'views.list')
  assert.equal(listZh.locale, 'zh-CN')
  assert.equal(listZh.plugins.length, 2)
  assert.equal(listZh.plugins[0].title, '问题追踪')
  assert.equal(listZh.plugins[0].state, 'ready')
  assert.equal(listZh.plugins[0].views[0].title, '问题列表')
  assert.equal(listZh.plugins[0].views[0].pane, true)
  assert.equal(listZh.plugins[0].views[2].fallback, 'issues')
  assert.equal(listZh.plugins[0].actions[0].title, '新建问题')
  assert.equal(listZh.plugins[0].slots.length, 2)
  assert.equal(listZh.plugins[0].slots[0].slot, 'sidebar.page')
  assert.equal(listZh.plugins[0].slots[0].title, '追踪页')
  assert.equal(listZh.plugins[0].slots[0].view, 'dashboard')
  assert.deepEqual(listZh.badges, { [PLUGIN_A]: { 'main-page': 5 } })
  assert.deepEqual(listZh.plugins[0].settings, [
    { key: 'apiToken', title: 'API 令牌', description: null },
    { key: 'workspace', title: 'Workspace', description: null },
  ])
  assert.equal(listZh.plugins[1].state, 'needsSetup')
  assert.deepEqual(listZh.plugins[1].missingSettings, [{ key: 'apiToken', title: 'API 令牌' }])
  assert.equal(listZh.pendingProjectAdds.length, 1)
  assert.equal(listZh.pendingProjectAdds[0].requestId, 'req-001')
  const serializedList = JSON.stringify(listZh)
  assert.equal(serializedList.includes(SECRET_CANARY), false, 'secret/values leaked')

  // Disabled settings-only plugins remain discoverable in views.list for Settings search.
  const disabledSettingsOnly = makeInstalledPlugin({
    id: 'p111111111111',
    enabled: false,
    contents: {
      ...makeInstalledPlugin().contents,
      name: 'quiet-cfg',
      title: 'Quiet Config',
      titles: { en: 'Quiet Config', 'zh-CN': '静默配置' },
      views: [],
      actions: [],
      slots: [],
      settings: [
        {
          key: 'endpoint',
          type: 'string',
          title: 'Endpoint URL',
          titles: { en: 'Endpoint URL', 'zh-CN': '接口地址' },
          description: 'Custom API base URL',
          descriptions: { en: 'Custom API base URL', 'zh-CN': '自定义接口基础地址' },
        },
      ],
    },
  })
  plugins.push(disabledSettingsOnly)
  const listWithSettingsOnly = await service.handle(0, 101, { action: 'views.list' })
  const quiet = listWithSettingsOnly.plugins.find((p) => p.pluginId === 'p111111111111')
  assert.ok(quiet, 'disabled settings-only plugin must appear in views.list')
  assert.equal(quiet.enabled, false)
  assert.deepEqual(quiet.settings, [
    { key: 'endpoint', title: '接口地址', description: '自定义接口基础地址' },
  ])
  plugins.pop()
  assert.equal(
    serializedList.includes('/Users/secret/dev/my-plugin'),
    false,
    'local source path leaked',
  )

  // Filter by pluginId and switch locale to English.
  locale = 'en'
  const listOne = await service.handle(0, 2, { action: 'views.list', pluginId: PLUGIN_A })
  assert.equal(listOne.plugins.length, 1)
  assert.equal(listOne.plugins[0].title, 'Issue Tracker')
  assert.equal(listOne.plugins[0].views[0].title, 'Issues')

  // 2. views.data forwards params, active sessionId context, and returns list content.
  rpcCalls.length = 0
  const dataRes = await service.handle(0, 3, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'issues',
    params: { filter: 'open' },
  })
  assert.equal(dataRes.ok, true)
  assert.equal(dataRes.view.kind, 'list')
  assert.equal(dataRes.view.rows[0].title, 'Fix crash on startup')
  assert.deepEqual(rpcCalls[0], [
    'plugins.viewData',
    {
      pluginId: PLUGIN_A,
      viewId: 'issues',
      params: { filter: 'open' },
      sessionId: 'sess-42',
    },
  ])

  // 3. When no active session exists, views.data verifies projectPath through ctx.project().
  activeSessionId = ''
  rpcCalls.length = 0
  await service.handle(0, 4, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'dashboard',
    projectPath: '/workspace/app',
    tables: { t1: { page: 2, sort: { column: 'updated', descending: true } } },
  })
  assert.deepEqual(rpcCalls[0], [
    'plugins.viewData',
    {
      pluginId: PLUGIN_A,
      viewId: 'dashboard',
      projectPath: '/workspace/app',
      tables: { t1: { page: 2, sort: { column: 'updated', descending: true } } },
    },
  ])

  // Untrusted projectPath must fail closed with invalid_path.
  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'views.data',
        pluginId: PLUGIN_A,
        viewId: 'dashboard',
        projectPath: '/etc/passwd',
      }),
    (err) => err?.code === 'invalid_path',
  )

  // 4. Page picture hash caching: first response caches safe data URL, second omits src and gets filled.
  let pageCall = 0
  viewDataHandler = async (params) => {
    pageCall++
    if (pageCall === 1) {
      return {
        ok: true,
        view: {
          kind: 'page',
          blocks: [
            {
              type: 'image',
              alt: 'Logo',
              picture: { hash: 'h1', src: VALID_PNG_DATA, width: 1, height: 1 },
            },
            {
              type: 'image',
              alt: 'Bad',
              picture: { hash: 'hbad', src: 'https://evil.example/x.png', width: 1, height: 1 },
            },
          ],
        },
      }
    }
    assert.deepEqual(params.known, ['h1'])
    return {
      ok: true,
      view: {
        kind: 'page',
        blocks: [
          {
            type: 'image',
            alt: 'Logo',
            picture: { hash: 'h1', width: 1, height: 1 },
          },
        ],
      },
    }
  }
  const page1 = await service.handle(0, 6, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'dashboard',
  })
  assert.equal(page1.view.blocks[0].picture.src, VALID_PNG_DATA)
  assert.equal(page1.view.blocks[1].picture.src, undefined, 'external image URL must be stripped')

  const page2 = await service.handle(0, 7, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'dashboard',
  })
  assert.equal(page2.view.blocks[0].picture.src, VALID_PNG_DATA, 'cached picture restored by hash')

  // 5. Custom view exposes fallbackViewId recorded from views.list.
  viewDataHandler = async () => ({
    ok: true,
    view: { kind: 'custom', html: '<h1>Hello</h1>' },
  })
  const customRes = await service.handle(0, 8, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'custom-board',
  })
  assert.equal(customRes.ok, true)
  assert.equal(customRes.view.kind, 'custom')
  assert.equal(customRes.fallbackViewId, 'issues')

  // 6. Host RPC error on views.data degrades to ok: false without throwing or leaking raw error text.
  viewDataHandler = async () => {
    throw new Error(`boom ${SECRET_CANARY}`)
  }
  const failedData = await service.handle(0, 9, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'issues',
  })
  assert.equal(failedData.ok, false)
  assert.equal(failedData.error.code, 'request_failed')
  assert.equal(JSON.stringify(failedData).includes(SECRET_CANARY), false)

  // 7. views.action forwards block, row, values (all supported types), and context.
  activeSessionId = 'sess-42'
  rpcCalls.length = 0
  const actRes = await service.handle(0, 10, {
    action: 'views.action',
    pluginId: PLUGIN_A,
    viewId: 'dashboard',
    params: { tab: 'main' },
    actionId: 'save-form',
    block: 'filter-form',
    row: 'row-1',
    values: {
      title: 'Hello',
      enabled: true,
      limit: 25,
      emptyNum: null,
      tags: ['bug', 'ui'],
    },
  })
  assert.equal(actRes.ok, true)
  assert.equal(actRes.notice, 'Issue updated')
  assert.deepEqual(actRes.open, { view: 'issues', params: { filter: 'mine' } })
  assert.deepEqual(rpcCalls[0], [
    'plugins.viewAction',
    {
      pluginId: PLUGIN_A,
      viewId: 'dashboard',
      params: { tab: 'main' },
      action: 'save-form',
      block: 'filter-form',
      row: 'row-1',
      values: {
        title: 'Hello',
        enabled: true,
        limit: 25,
        emptyNum: null,
        tags: ['bug', 'ui'],
      },
      sessionId: 'sess-42',
    },
  ])

  // 8. views.runAction, views.slotRun, and views.slotItems forward session context.
  rpcCalls.length = 0
  const runRes = await service.handle(0, 11, {
    action: 'views.runAction',
    pluginId: PLUGIN_A,
    actionId: 'create-issue',
  })
  assert.equal(runRes.ok, true)
  assert.equal(runRes.notice, 'Action triggered')
  assert.deepEqual(rpcCalls[0], [
    'plugins.actionRun',
    { pluginId: PLUGIN_A, actionId: 'create-issue', sessionId: 'sess-42' },
  ])

  rpcCalls.length = 0
  const entry = { pluginId: PLUGIN_A, entryId: 'issue-actions' }
  const search = await service.handle(0, 11, {
    action: 'views.slotSearch',
    ...entry,
    query: 'Issue 1',
  })
  assert.deepEqual(search.rows, [{ id: 'issue-1', title: 'Issue 1' }])
  assert.deepEqual(rpcCalls.pop(), ['plugins.slotSearch', { ...entry, query: 'Issue 1' }])
  const payload = { ...entry, of: 'artifact', type: 'document', title: 'notes', text: 'one\ntwo' }
  const output = await service.handle(0, 11, { action: 'views.slotExport', ...payload })
  assert.deepEqual(output.content, [{ text: payload.text }, { base64: 'QQ==' }])
  assert.equal(output.name, 'notes.txt')
  assert.deepEqual(rpcCalls.pop(), ['plugins.slotExport', payload])
  await assert.rejects(
    service.handle(0, 11, { action: 'views.slotExport', ...payload, of: 'other' }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    service.handle(0, 11, { action: 'views.slotSearch', ...entry, query: 'a'.repeat(501) }),
    { code: 'invalid_request' },
  )
  const slotRunRes = await service.handle(0, 12, {
    action: 'views.slotRun',
    pluginId: PLUGIN_A,
    entryId: 'open-count',
    subject: { kind: 'item', id: 'open' },
  })
  assert.equal(slotRunRes.ok, true)
  assert.equal(slotRunRes.notice, 'Slot executed')
  assert.deepEqual(rpcCalls[0], [
    'plugins.slotRun',
    {
      pluginId: PLUGIN_A,
      entryId: 'open-count',
      subject: { kind: 'item', id: 'open' },
      sessionId: 'sess-42',
    },
  ])

  rpcCalls.length = 0
  const slotItemsRes = await service.handle(0, 13, {
    action: 'views.slotItems',
    pluginId: PLUGIN_A,
    entryId: 'open-count',
    fresh: true,
  })
  assert.equal(slotItemsRes.ok, true)
  assert.equal(slotItemsRes.sessionId, 'sess-42')
  assert.equal(slotItemsRes.items.length, 1)
  assert.equal(slotItemsRes.refreshSeconds, 30)
  assert.deepEqual(rpcCalls[0], [
    'plugins.slotItems',
    { pluginId: PLUGIN_A, entryId: 'open-count', sessionId: 'sess-42', fresh: true },
  ])

  // 8.5 Multiline draft/text subjects, draft insert/replace results, explicit/null sessionId, and file/code about contexts.
  rpcCalls.length = 0
  const multilineDraft = 'Line 1\nLine 2\r\n\tIndented line 3'
  const draftRunRes = await service.handle(0, 130, {
    action: 'views.slotRun',
    pluginId: PLUGIN_A,
    entryId: 'open-count',
    subject: { kind: 'draft', text: multilineDraft },
    sessionId: 'sess-42',
  })
  assert.equal(draftRunRes.ok, true)
  assert.deepEqual(rpcCalls[0], [
    'plugins.slotRun',
    {
      pluginId: PLUGIN_A,
      entryId: 'open-count',
      subject: { kind: 'draft', text: multilineDraft },
      sessionId: 'sess-42',
    },
  ])

  rpcCalls.length = 0
  const draftClick = (projectPath) => ({
    action: 'views.slotRun',
    pluginId: PLUGIN_A,
    entryId: 'open-count',
    subject: { kind: 'draft', text: multilineDraft, projectPath },
  })
  await assert.rejects(service.handle(0, 136, draftClick('/workspace/app')), {
    code: 'invalid_request',
  })
  await assert.rejects(service.handle(8, 137, draftClick('/private')), { code: 'invalid_path' })
  assert.deepEqual(rpcCalls, [])
  const valid = draftClick('/workspace/app')
  await service.handle(8, 138, valid)
  assert.deepEqual(rpcCalls.pop(), [
    'plugins.slotRun',
    {
      pluginId: PLUGIN_A,
      entryId: 'open-count',
      subject: valid.subject,
    },
  ])
  await assert.rejects(
    service.handle(8, 139, {
      ...valid,
      subject: { ...valid.subject, kind: 'text' },
    }),
    { code: 'unexpected_field' },
  )

  const windowSlotItems = await service.handle(0, 131, {
    action: 'views.slotItems',
    pluginId: PLUGIN_A,
    entryId: 'open-count',
    sessionId: null,
  })
  assert.equal(windowSlotItems.ok, true)
  assert.equal(windowSlotItems.sessionId, null)
  assert.deepEqual(rpcCalls[0], [
    'plugins.slotItems',
    { pluginId: PLUGIN_A, entryId: 'open-count' },
  ])

  viewDataHandler = async () => ({ ok: true, view: { kind: 'actions', actions: [] } })
  rpcCalls.length = 0
  const fileAboutRes = await service.handle(0, 132, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'issues',
    projectPath: '/workspace/app',
    sessionId: 'sess-42',
    about: {
      kind: 'file',
      entry: 'open-count',
      projectPath: '/workspace/app',
      path: 'src/index.ts',
      sessionId: 'sess-42',
    },
  })
  assert.equal(fileAboutRes.ok, true)
  assert.deepEqual(rpcCalls[0][1].about, {
    kind: 'file',
    entry: 'open-count',
    projectPath: '/workspace/app',
    path: 'src/index.ts',
    sessionId: 'sess-42',
  })

  rpcCalls.length = 0
  const codeAboutRes = await service.handle(0, 133, {
    action: 'views.data',
    pluginId: PLUGIN_A,
    viewId: 'issues',
    about: {
      kind: 'code',
      entry: 'open-count',
      language: 'rust',
      code: 'fn main() {\n    println!("hi");\n}\n',
    },
  })
  assert.equal(codeAboutRes.ok, true)
  assert.equal(rpcCalls[0][1].about.code.includes('\n'), true)

  // 9. views.answerProjectAdd handles success and already-settled not_found cleanly.
  const ansOk = await service.handle(0, 14, {
    action: 'views.answerProjectAdd',
    requestId: 'req-001',
    allow: true,
  })
  assert.deepEqual(ansOk, {
    action: 'views.answerProjectAdd',
    requestId: 'req-001',
    allow: true,
    ok: true,
  })

  answerProjectAddHandler = async () => {
    throw new PortRequestError({ code: 'not_found', message: 'expired' })
  }
  const ansSettled = await service.handle(0, 15, {
    action: 'views.answerProjectAdd',
    requestId: 'req-001',
    allow: false,
  })
  assert.equal(ansSettled.ok, true)
  assert.equal(ansSettled.alreadySettled, true)

  // 10. Strict wire validation rejects unknown keys, invalid IDs, arbitrary host methods, bad values.
  await assert.rejects(
    () => service.handle(0, 16, { action: 'views.list', hostMethod: 'plugins.uninstall' }),
    (err) => err?.code === 'unexpected_field',
  )
  await assert.rejects(
    () => service.handle(0, 17, { action: 'plugins.list' }),
    (err) => err?.code === 'invalid_request',
  )
  await assert.rejects(
    () => service.handle(0, 18, { action: 'views.data', pluginId: 'bad-id', viewId: 'issues' }),
    (err) => err?.code === 'invalid_request',
  )
  await assert.rejects(
    () => service.handle(0, 19, { action: 'views.data', pluginId: PLUGIN_A, viewId: '../x' }),
    (err) => err?.code === 'invalid_request',
  )
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'views.action',
        pluginId: PLUGIN_A,
        viewId: 'issues',
        actionId: 'save',
        values: { x: Number.NaN },
      }),
    (err) => err?.code === 'invalid_request',
  )

  // 11. receive(event) forwards plugin change, viewChanged, badges, ui, items, and projectAdd events.
  emitted.length = 0
  service.receive({ type: 'plugins.changed' })
  service.receive({ type: 'plugins.changed' })
  assert.equal(emitted.filter((e) => e.data?.event === 'views.changed').length, 1)

  service.receive({
    type: 'plugins.viewChanged',
    pluginId: PLUGIN_A,
    views: [{ view: 'issues' }],
  })
  assert.equal(
    emitted.some((e) => e.data?.event === 'views.changed' && e.data?.pluginId === PLUGIN_A),
    true,
  )

  service.receive({
    type: 'plugins.badges',
    badges: { [PLUGIN_A]: { 'main-page': 9 } },
  })
  assert.equal(
    emitted.some((e) => e.data?.event === 'views.badges'),
    true,
  )

  service.receive({
    type: 'plugins.ui',
    pluginId: PLUGIN_A,
    title: 'Issue Tracker',
    request: { kind: 'toast', text: 'Synced', tone: 'success' },
  })
  assert.equal(
    emitted.some((e) => e.data?.event === 'views.ui'),
    true,
  )

  for (const project of [
    {},
    { projectPath: null },
    { projectPath: '/workspace/app', workflowId: 'review' },
  ]) {
    const request = { kind: 'compose', text: multilineDraft, focus: false, ...project }
    service.receive({ type: 'plugins.ui', pluginId: PLUGIN_A, title: 'Issue Tracker', request })
    assert.deepEqual(emitted.at(-1), {
      id: 0,
      data: { event: 'views.ui', pluginId: PLUGIN_A, title: 'Issue Tracker', request },
    })
  }

  service.receive({ type: 'plugins.projectAddAsked', ask: pendingAsks[0] })
  assert.equal(
    emitted.some((e) => e.data?.event === 'views.projectAddAsked'),
    true,
  )

  service.receive({ type: 'plugins.projectAddSettled', requestId: 'req-001' })
  assert.equal(
    emitted.some((e) => e.data?.event === 'views.projectAddSettled'),
    true,
  )

  // 11.5 Custom HTML frame lifecycle: views.frameOpen, views.frameSay (+reconnect retry), views.frameLog, plugins.frameTold filtering, views.frameClose.
  viewDataHandler = async () => ({
    ok: true,
    view: {
      kind: 'custom',
      html: '<main><iframe srcdoc="bad"></iframe><button id="go">Go</button></main>',
    },
  })
  rpcCalls.length = 0
  const frameOpenRes = await service.handle(0, 21, {
    action: 'views.frameOpen',
    pluginId: PLUGIN_A,
    viewId: 'custom-board',
    params: { board: 'sprint' },
    theme: 'dark',
    locale: 'zh-CN',
  })
  assert.equal(frameOpenRes.ok, true)
  assert.match(frameOpenRes.frame, /^[0-9a-f]{32}$/)
  assert.match(frameOpenRes.bridgeToken, /^[0-9a-f]{64}$/)
  assert.equal(frameOpenRes.fallbackViewId, 'issues')
  assert.equal(frameOpenRes.document.includes('sandbox="allow-scripts"'), true)
  assert.equal(frameOpenRes.document.includes('srcdoc_'), true, 'inner srcdoc must be neutralized')
  assert.equal(frameOpenRes.document.includes(frameOpenRes.bridgeToken), true)
  assert.equal(
    rpcCalls.some(([m, p]) => m === 'plugins.frameOpen' && p.frame === frameOpenRes.frame),
    true,
  )

  // views.frameSay forwards clicked=true and retries after automatic frameOpen on not_found.
  let sayAttempts = 0
  frameSayHandler = async (params) => {
    sayAttempts++
    if (sayAttempts === 1) return { ok: false, error: { code: 'not_found' } }
    assert.equal(params.frame, frameOpenRes.frame)
    assert.equal(params.clicked, true)
    assert.equal(params.message, '{"ping":1}')
    return { ok: true }
  }
  rpcCalls.length = 0
  const sayRes = await service.handle(0, 22, {
    action: 'views.frameSay',
    frame: frameOpenRes.frame,
    message: '{"ping":1}',
    clicked: true,
  })
  assert.equal(sayRes.ok, true)
  assert.equal(sayAttempts, 2)
  assert.equal(
    rpcCalls.some(([m]) => m === 'plugins.frameOpen'),
    true,
    'not_found must re-register frame before retrying frameSay',
  )

  // Invalid JSON in frameSay must be rejected.
  await assert.rejects(
    () =>
      service.handle(0, 23, {
        action: 'views.frameSay',
        frame: frameOpenRes.frame,
        message: '{bad-json',
      }),
    (err) => err?.code === 'invalid_request',
  )

  // views.frameLog forwards sanitized log lines.
  const logRes = await service.handle(0, 24, {
    action: 'views.frameLog',
    frame: frameOpenRes.frame,
    text: 'TypeError: boom\u0000\nline 2',
  })
  assert.equal(logRes.ok, true)
  assert.equal(loggedFrames.length, 1)
  assert.equal(loggedFrames[0].text.includes('\u0000'), false)

  // plugins.frameTold only forwards owned open frames and filters foreign frame IDs.
  emitted.length = 0
  const foreignFrame = 'f'.repeat(32)
  service.receive({
    type: 'plugins.frameTold',
    frames: [foreignFrame, frameOpenRes.frame],
    message: '{"items":[1,2]}',
  })
  const toldEvent = emitted.find((e) => e.data?.event === 'views.frameTold')
  assert.ok(toldEvent)
  assert.deepEqual(toldEvent.data.frames, [frameOpenRes.frame])
  assert.equal(toldEvent.data.message, '{"items":[1,2]}')

  // Open a second frame and verify close() cleans up any unclosed frame on the host.
  const frameOpen2 = await service.handle(0, 25, {
    action: 'views.frameOpen',
    pluginId: PLUGIN_A,
    viewId: 'custom-board',
    theme: 'light',
  })
  assert.equal(frameOpen2.ok, true)
  await service.handle(0, 26, { action: 'views.frameClose', frame: frameOpenRes.frame })
  assert.equal(closedFrames.includes(frameOpenRes.frame), true)

  // 12. close() stops further events, closes remaining host frames, and rejects new requests.
  await service.close()
  assert.equal(closedFrames.includes(frameOpen2.frame), true, 'close() must close open frames')
  emitted.length = 0
  service.receive({ type: 'plugins.projectAddSettled', requestId: 'req-002' })
  assert.equal(emitted.length, 0)
  await assert.rejects(
    () => service.handle(0, 27, { action: 'views.list' }),
    (err) => err?.code === 'request_failed',
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [{ module: viewsMod }, { module: protoMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-market-views.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), { resolve, logLevel: 'silent' }),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), {
      resolve,
      logLevel: 'silent',
    }),
  ])
  await verifyLiveMarketViews({
    MarketViews: viewsMod.MarketViews,
    isMarketViewsAction: viewsMod.isMarketViewsAction,
    PreviewError: protoMod.PreviewError,
    PortRequestError: rpcMod.PortRequestError,
  })
  console.log('Live market views checks passed.')
}
