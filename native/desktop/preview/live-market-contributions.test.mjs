// Run alone with `node native/desktop/preview/live-market-contributions.test.mjs`.
// Synthetic in-memory verification for MarketContributions (`plugins.refs`,
// `plugins.mentionSearch`, `plugins.linkCard`, `plugins.resources`, and `plugins.changed`).
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const PLUGIN_ID = 'p112233445566'
const SECRET_CANARY = 'sk-contrib-secret-canary-998811'
const BEARER_CANARY = `Bearer ${SECRET_CANARY}`
const PNG_DATA_URL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='

function assertNoCanaries(value, label) {
  const text = JSON.stringify(value)
  assert.equal(text.includes(SECRET_CANARY), false, `${label} leaked SECRET_CANARY`)
  assert.equal(text.includes(BEARER_CANARY), false, `${label} leaked BEARER_CANARY`)
}

export async function verifyLiveMarketContributions({ MarketContributions }) {
  let nowMs = 1_700_000_000_000
  let refsSupported = true
  let resourcesSupported = true
  let pluginRev = 'rev-1'
  let mentionFail = false
  let linkCardMode = 'ready'

  const emitted = []
  const rpcLog = []

  const ctx = {
    profile: '/tmp/test-contrib',
    locale: () => 'zh-CN',
    cloud: () => true,
    emit: (id, data) => emitted.push({ id, data }),
    session: () => '',
    listed: () => false,
    port: {
      async request(method, params) {
        rpcLog.push({ method, params: structuredClone(params) })
        switch (method) {
          case 'plugins.refs':
            if (!refsSupported) throw new Error('Unknown method: plugins.refs')
            return {
              plugins: [
                {
                  pluginId: PLUGIN_ID,
                  name: 'linear-helper',
                  title: 'Linear Helper',
                  icon: PNG_DATA_URL,
                  revision: pluginRev,
                  mentions: [
                    {
                      id: 'issues',
                      title: { en: 'Linear Issues', 'zh-CN': 'Linear 议题' },
                      icon: 'bug',
                    },
                  ],
                  links: [
                    {
                      id: 'issue-link',
                      patterns: ['https://linear.app/{team}/issue/{key}/**', 'http://bad.test/*'],
                      icon: 'link',
                    },
                  ],
                  tools: ['list_issues'],
                },
              ],
            }

          case 'plugins.mentionSearch':
            if (mentionFail) {
              return {
                ok: false,
                error: { code: 'failed', detail: `Token expired: ${BEARER_CANARY}` },
              }
            }
            return {
              ok: true,
              items: [
                {
                  id: 'ENG-42',
                  title: 'Fix GPUI mention keyboard navigation',
                  subtitle: 'In Progress · @alice',
                  end: 'High',
                  icon: 'bug',
                  word: 'ENG-42',
                },
                {
                  id: 'bad id with spaces',
                  title: 'Design Token Audit',
                  subtitle: 'Todo',
                },
              ],
              truncated: true,
            }

          case 'plugins.linkCard':
            if (linkCardMode === 'failed') {
              return {
                ok: false,
                error: { code: 'failed', detail: `Upstream 401 ${BEARER_CANARY}` },
              }
            }
            if (linkCardMode === 'bad-image') {
              return {
                ok: true,
                card: {
                  template: 'media-row',
                  label: 'ENG-42',
                  end: '2h ago',
                  title: 'Fix GPUI mention keyboard navigation',
                  subtitle: 'Engineering · Sprint 14',
                  icon: 'bug',
                  badges: [
                    { text: 'In Progress', tone: 'info' },
                    { text: 'Frontend', tone: 'neutral' },
                  ],
                  fields: [
                    { label: 'Priority', value: 'High', tone: 'warning' },
                    { label: 'ID', value: 'ENG-42', mono: true },
                  ],
                  body: `Summary without secrets (${BEARER_CANARY})`,
                  media: { src: 'javascript:alert(1)', alt: 'blocked' },
                  footer: {
                    text: 'Alice',
                    secondary: 'Linear',
                    image: PNG_DATA_URL,
                    tag: 'Issue',
                  },
                },
              }
            }
            return {
              ok: true,
              card: {
                template: 'reference',
                label: 'ENG-42',
                end: '10m ago',
                title: 'Fix GPUI mention keyboard navigation',
                badges: [{ text: 'Open', tone: 'success' }],
                fields: [{ label: 'Comments', value: '5' }],
                media: { src: PNG_DATA_URL, alt: 'preview' },
                footer: { text: 'Alice', secondary: 'Linear', tag: 'ENG' },
              },
            }

          case 'plugins.resources': {
            if (!resourcesSupported) throw new Error('Unknown method: plugins.resources')
            const map = {
              commands: [
                {
                  name: 'triage',
                  title: 'Triage Issues',
                  description: 'Sort incoming Linear issues',
                  path: 'commands/triage.md',
                  pluginId: PLUGIN_ID,
                  pluginName: 'linear-helper',
                  plugin: 'Linear Helper',
                  file: '/plugins/linear-helper/commands/triage.md',
                },
              ],
              roles: [
                {
                  name: 'reviewer',
                  title: 'Issue Reviewer',
                  description: 'Reviews ticket acceptance criteria',
                  path: 'roles/reviewer.md',
                  pluginId: PLUGIN_ID,
                  pluginName: 'linear-helper',
                  plugin: 'Linear Helper',
                  file: '/plugins/linear-helper/roles/reviewer.md',
                },
              ],
              themes: [
                {
                  name: 'linear-dark',
                  title: 'Linear Dark',
                  description: 'Crisp high-contrast theme',
                  path: 'themes/linear-dark.json',
                  pluginId: PLUGIN_ID,
                  pluginName: 'linear-helper',
                  plugin: 'Linear Helper',
                  file: '/plugins/linear-helper/themes/linear-dark.json',
                },
              ],
              templates: [
                {
                  name: 'rfc',
                  title: 'Engineering RFC',
                  description: 'Structured RFC template',
                  path: 'templates/rfc',
                  pluginId: PLUGIN_ID,
                  pluginName: 'linear-helper',
                  plugin: 'Linear Helper',
                  file: '/plugins/linear-helper/templates/rfc',
                },
              ],
            }
            return { items: map[params.kind] ?? [] }
          }

          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const contrib = new MarketContributions(ctx, () => nowMs)

  // 1. Strict request validation.
  await assert.rejects(() => contrib.handle(0, 1, { action: 'controls.get' }), {
    code: 'invalid_request',
  })
  await assert.rejects(() => contrib.handle(0, 2, { action: 'contributions.refs', extra: 1 }), {
    code: 'unexpected_field',
  })
  await assert.rejects(
    () =>
      contrib.handle(0, 3, {
        action: 'contributions.mentionSearch',
        pluginId: '../bad',
        source: 'issues',
        query: 'x',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      contrib.handle(0, 4, {
        action: 'contributions.linkCard',
        pluginId: PLUGIN_ID,
        link: 'issue-link',
        url: 'http://insecure.example/1',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      contrib.handle(0, 5, {
        action: 'contributions.linkCard',
        pluginId: PLUGIN_ID,
        link: 'issue-link',
        url: 'https://user:pass@linear.app/eng/issue/ENG-42',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () => contrib.handle(0, 6, { action: 'contributions.resources', kind: 'scripts' }),
    { code: 'invalid_request' },
  )

  // 2. plugins.refs: localized mention title, invalid patterns filtered out, revision diff invalidation.
  const refs1 = await contrib.handle(0, 7, { action: 'contributions.refs' })
  assert.equal(refs1.supported, true)
  assert.equal(refs1.plugins.length, 1)
  assert.equal(refs1.plugins[0].mentions[0].title, 'Linear 议题')
  assert.deepEqual(refs1.plugins[0].links[0].patterns, ['https://linear.app/{team}/issue/{key}/**'])
  assert.deepEqual(refs1.invalidatedPluginIds, [])

  pluginRev = 'rev-2'
  const refs2 = await contrib.handle(0, 8, { action: 'contributions.refs' })
  assert.deepEqual(refs2.invalidatedPluginIds, [PLUGIN_ID])

  // Older host fallback for plugins.refs.
  refsSupported = false
  const refsOld = await contrib.handle(0, 9, { action: 'contributions.refs' })
  assert.equal(refsOld.supported, false)
  assert.deepEqual(refsOld.plugins, [])
  refsSupported = true

  // 3. plugins.mentionSearch: success with canonical mentionWord + error redaction.
  const mOk = await contrib.handle(0, 10, {
    action: 'contributions.mentionSearch',
    pluginId: PLUGIN_ID,
    source: 'issues',
    query: 'gpui',
  })
  assert.equal(mOk.ok, true)
  assert.equal(mOk.truncated, true)
  assert.equal(mOk.items.length, 2)
  assert.equal(mOk.items[0].word, 'ENG-42')
  assert.equal(mOk.items[1].word, 'Design-Token-Audit')

  mentionFail = true
  const mErr = await contrib.handle(0, 11, {
    action: 'contributions.mentionSearch',
    pluginId: PLUGIN_ID,
    source: 'issues',
    query: 'gpui',
  })
  assert.equal(mErr.ok, false)
  assert.equal(mErr.error.code, 'failed')
  assertNoCanaries(mErr, 'mentionSearch error')
  mentionFail = false

  // 4. plugins.linkCard: reference template, unsafe media blocked, body/error redacted.
  const cardOk = await contrib.handle(0, 12, {
    action: 'contributions.linkCard',
    pluginId: PLUGIN_ID,
    link: 'issue-link',
    url: 'https://linear.app/eng/issue/ENG-42/fix-gpui',
  })
  assert.equal(cardOk.ok, true)
  assert.equal(cardOk.card.template, 'reference')
  assert.equal(cardOk.card.media.src, PNG_DATA_URL)

  linkCardMode = 'bad-image'
  const cardSanitized = await contrib.handle(0, 13, {
    action: 'contributions.linkCard',
    pluginId: PLUGIN_ID,
    link: 'issue-link',
    url: 'https://linear.app/eng/issue/ENG-42/fix-gpui',
  })
  assert.equal(cardSanitized.ok, true)
  assert.equal(cardSanitized.card.template, 'media-row')
  assert.equal(cardSanitized.card.media, null, 'unsafe javascript: media URL must be stripped')
  assert.equal(cardSanitized.card.footer.image, PNG_DATA_URL)
  assertNoCanaries(cardSanitized, 'linkCard body')

  linkCardMode = 'failed'
  const cardErr = await contrib.handle(0, 14, {
    action: 'contributions.linkCard',
    pluginId: PLUGIN_ID,
    link: 'issue-link',
    url: 'https://linear.app/eng/issue/ENG-42/fix-gpui',
  })
  assert.equal(cardErr.ok, false)
  assert.equal(cardErr.error.code, 'failed')
  assertNoCanaries(cardErr, 'linkCard error')
  linkCardMode = 'ready'

  // Plugin resources expose supported kinds only, including on older hosts.
  const allRes = await contrib.handle(0, 15, { action: 'contributions.resources' })
  assert.equal(allRes.supported, true)
  assert.equal(allRes.commands.length, 1)
  assert.equal(allRes.commands[0].qualifiedCommand, '/triage')
  assert.equal(allRes.roles.length, 1)
  assert.ok(!('themes' in allRes))
  await assert.rejects(
    contrib.handle(0, 15, { action: 'contributions.resources', kind: 'themes' }),
    { code: 'invalid_request' },
  )
  assert.equal(allRes.templates.length, 1)

  const cmdOnly = await contrib.handle(0, 16, {
    action: 'contributions.resources',
    kind: 'commands',
  })
  assert.equal(cmdOnly.commands.length, 1)
  assert.equal(cmdOnly.roles.length, 0)

  resourcesSupported = false
  const resOld = await contrib.handle(0, 17, { action: 'contributions.resources' })
  assert.equal(resOld.supported, false)
  resourcesSupported = true

  // 5b. Older remote host returning port-rpc `method_not_found` degrades cleanly.
  const olderRemoteContrib = new MarketContributions({
    profile: '',
    locale: () => 'en',
    cloud: () => false,
    emit: () => {},
    port: {
      async request() {
        const err = new Error('RPC failed')
        err.code = 'method_not_found'
        throw err
      },
    },
  })
  const remoteOldRefs = await olderRemoteContrib.handle(0, 101, { action: 'contributions.refs' })
  assert.equal(remoteOldRefs.supported, false)
  assert.deepEqual(remoteOldRefs.plugins, [])
  const remoteOldRes = await olderRemoteContrib.handle(0, 102, {
    action: 'contributions.resources',
  })
  assert.equal(remoteOldRes.supported, false)
  await olderRemoteContrib.close()

  // 6. plugins.changed push event coalescing & close.
  emitted.length = 0
  nowMs += 1_000
  contrib.receive({ type: 'plugins.changed' })
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].data, { event: 'contributions.changed', scope: 'plugins' })

  await contrib.close()
  await assert.rejects(() => contrib.handle(0, 18, { action: 'contributions.refs' }), {
    code: 'operation_restricted',
  })
  assert.ok(rpcLog.length > 0)
}

export async function verifyPluginMentionSendProtocol({ parseLiveRequest, sendLiveMessage }) {
  const mention = {
    pluginId: PLUGIN_ID,
    source: 'issues',
    item: 'ENG-42',
    word: 'ENG-42',
    name: 'Fix GPUI scroll anchor',
  }

  // prompt, create, and queue all accept validated pluginMentions.
  const promptReq = parseLiveRequest(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'prompt',
      text: 'Please review @ENG-42',
      pluginMentions: [mention],
    }),
  )
  assert.equal(promptReq.op, 'prompt')
  assert.deepEqual(promptReq.pluginMentions, [mention])

  const createReq = parseLiveRequest(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'create',
      epoch: 1,
      project: '',
      agent: 'claude',
      text: 'Investigate @ENG-42',
      pluginMentions: [mention],
    }),
  )
  assert.equal(createReq.op, 'create')
  assert.deepEqual(createReq.pluginMentions, [mention])

  const queueReq = parseLiveRequest(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'queue',
      now: false,
      token: 3,
      text: 'Follow up on @ENG-42',
      pluginMentions: [mention],
    }),
  )
  assert.equal(queueReq.op, 'queue')
  assert.deepEqual(queueReq.pluginMentions, [mention])

  // Reject malformed pluginMentions (bad pluginId, whitespace word, extra fields, >limit).
  assert.throws(
    () =>
      parseLiveRequest(
        JSON.stringify({
          v: 1,
          id: 0,
          op: 'prompt',
          text: 'bad',
          pluginMentions: [{ ...mention, pluginId: '../evil' }],
        }),
      ),
    { code: 'invalid_request' },
  )
  assert.throws(
    () =>
      parseLiveRequest(
        JSON.stringify({
          v: 1,
          id: 0,
          op: 'prompt',
          text: 'bad',
          pluginMentions: [{ ...mention, word: 'two words' }],
        }),
      ),
    { code: 'invalid_request' },
  )
  assert.throws(
    () =>
      parseLiveRequest(
        JSON.stringify({
          v: 1,
          id: 0,
          op: 'prompt',
          text: 'bad',
          pluginMentions: [{ ...mention, extra: 1 }],
        }),
      ),
    { code: 'invalid_request' },
  )

  // sendLiveMessage appends `{ type: 'ref', ref: { kind: 'plugin', ... } }` blocks.
  let sentContent = null
  const fakePort = {
    request: async () => {
      throw new Error('attachments.add should not be called without attachments')
    },
  }
  await sendLiveMessage(
    fakePort,
    { text: 'Check @ENG-42', pluginMentions: [mention] },
    () => '',
    async (content) => {
      sentContent = content
      return 'ok'
    },
  )
  assert.deepEqual(sentContent, [
    { type: 'text', text: 'Check @ENG-42' },
    {
      type: 'ref',
      ref: {
        kind: 'plugin',
        pluginId: PLUGIN_ID,
        source: 'issues',
        item: 'ENG-42',
        word: 'ENG-42',
        name: 'Fix GPUI scroll anchor',
      },
    },
  ])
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
    const mod = await server.ssrLoadModule(
      path.join(import.meta.dirname, 'live-market-contributions.ts'),
    )
    const protoMod = await server.ssrLoadModule(path.join(import.meta.dirname, 'live-protocol.ts'))
    const attachMod = await server.ssrLoadModule(
      path.join(import.meta.dirname, 'live-attachments.ts'),
    )
    await verifyLiveMarketContributions({ MarketContributions: mod.MarketContributions })
    await verifyPluginMentionSendProtocol({
      parseLiveRequest: protoMod.parseLiveRequest,
      sendLiveMessage: attachMod.sendLiveMessage,
    })
    console.log('Live market contributions checks passed.')
  } finally {
    await server.close()
  }
}
