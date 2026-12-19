// Run alone with `node native/desktop/preview/authorization-url.test.mjs`.
// Pure unit tests for authorization URL validation, re-exports, and protocol permission mapping.
// Never opens a browser, touches real accounts/credentials, or makes network requests.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_CANARY = 'oauth-secret-canary-94821'
const PATH_CANARY = '/oauth/authorize/hidden-path-7712'
const QUERY_CANARY = `state=${SECRET_CANARY}&code_challenge=pkce-8821`
const FRAGMENT_CANARY = 'frag-token-5519'
const RAW_INPUT_CANARY = 'raw-tool-input-canary-4410'
const REASON_CANARY = 'permission-reason-canary-3319'
const MESSAGE_CANARY = `Sign in at https://auth.example.com:8443${PATH_CANARY}?${QUERY_CANARY}#${FRAGMENT_CANARY}`

const grant = {
  id: 'accept',
  kind: 'allow_once',
  name: `Open ${MESSAGE_CANARY}`,
  description: `Proceed to https://auth.example.com:8443${PATH_CANARY}?${QUERY_CANARY}`,
  preferred: true,
}
const deny = {
  id: 'decline',
  kind: 'reject_once',
  name: `Decline ${SECRET_CANARY}`,
  description: `Cancel ${REASON_CANARY}`,
  preferred: true,
}
const plainGrant = {
  id: 'accept',
  kind: 'allow_once',
  name: 'Allow',
  description: 'Run once',
  preferred: true,
}
const plainDeny = { id: 'decline', kind: 'reject_once', name: 'Deny', description: 'Skip' }
const always = { id: 'always', kind: 'allow_always', name: 'Always' }
const never = { id: 'never', kind: 'reject_always', name: 'Never' }
const notedDeny = { id: 'note', kind: 'reject_once', name: 'With note', note: true }

function assertNoCanary(value, label) {
  const json = JSON.stringify(value)
  for (const canary of [
    SECRET_CANARY,
    PATH_CANARY,
    QUERY_CANARY,
    FRAGMENT_CANARY,
    RAW_INPUT_CANARY,
    REASON_CANARY,
    'evil.example',
    '192.168.1.10',
    'javascript:',
  ]) {
    assert.equal(json.includes(canary), false, `${label}: leaked ${canary} in ${json}`)
  }
}

function makeUrlEntry({
  id = 'tool-auth',
  requestId = 'req-auth',
  server = 'Linear',
  url = `https://auth.example.com:8443${PATH_CANARY}?${QUERY_CANARY}#${FRAGMENT_CANARY}`,
  message = MESSAGE_CANARY,
  options = [grant, deny],
  pending = true,
  permissionResult = null,
  extraPermission = {},
  extraElicitation = {},
  entryElicitation = { kind: 'url', server, url },
  extraEntry = {},
} = {}) {
  return {
    id,
    kind: 'tool',
    title: `Authorize ${server} (${url})`,
    toolKind: 'other',
    status: pending ? 'pending' : 'completed',
    description: `desc ${RAW_INPUT_CANARY} ${url}`,
    rawInput: `${RAW_INPUT_CANARY} ${url}`,
    locations: [{ path: '/tmp/oauth-secret', line: 1 }],
    content: [{ type: 'markdown', markdown: message }],
    permission: pending
      ? {
          requestId,
          reason: REASON_CANARY,
          options,
          elicitation: { kind: 'url', server, message, url, ...extraElicitation },
          ...extraPermission,
        }
      : null,
    permissionResult,
    ...(entryElicitation !== undefined ? { elicitation: entryElicitation } : {}),
    ...extraEntry,
  }
}

export async function verifyAuthorizationUrl({
  validateMarketBrowserUrl,
  authorizationOrigin,
  reexportedValidateMarketBrowserUrl,
  sanitizeDeviceVerificationLocation,
  MessageMapper,
  PreviewError,
  toSafeErrorCode,
  sameWireMessage,
  parseAdapterObject,
}) {
  // 1. Re-export availability and zero-breakage on live-market-calls exports.
  assert.equal(typeof reexportedValidateMarketBrowserUrl, 'function')
  assert.equal(
    sanitizeDeviceVerificationLocation('https://github.com/login/device?user_code=SECRET#frag'),
    'https://github.com/login/device',
  )

  // 2. Pure URL validator and safe origin extractor.
  const validCases = [
    [
      `https://auth.example.com:8443${PATH_CANARY}?${QUERY_CANARY}#${FRAGMENT_CANARY}`,
      'https://auth.example.com:8443',
    ],
    ['https://linear.app/oauth/authorize?client_id=abc', 'https://linear.app'],
    ['http://127.0.0.1:8787/oauth/authorize?state=1', 'http://127.0.0.1:8787'],
    ['http://localhost:3000/oauth/authorize', 'http://localhost:3000'],
    ['http://[::1]:8787/oauth/authorize', 'http://[::1]:8787'],
    ['https://127.0.0.1:8443/oauth', 'https://127.0.0.1:8443'],
    ['https://[::1]:8443/oauth', 'https://[::1]:8443'],
  ]
  for (const [url, expectedOrigin] of validCases) {
    const safe = validateMarketBrowserUrl(url)
    assert.ok(safe, `Expected allowed URL: ${url}`)
    assert.equal(reexportedValidateMarketBrowserUrl(url), safe)
    assert.equal(authorizationOrigin(url), expectedOrigin)
  }

  const invalidUrls = [
    '',
    null,
    undefined,
    42,
    `https://linear.app/oauth?x=${'a'.repeat(17_000)}`,
    'http://evil.example/oauth?state=1',
    'http://192.168.1.10:8080/oauth',
    'https://192.168.1.10/oauth',
    'https://192.0.0.1/oauth',
    'https://[::ffff:192.0.0.1]/oauth',
    'https://10.0.0.5/oauth',
    'https://172.16.0.5/oauth',
    'https://169.254.169.254/latest/meta-data/',
    'https://100.64.0.1/oauth',
    'http://0.0.0.0:8080/oauth',
    'http://127.1:8080/oauth',
    'http://0177.0.0.1:8080/oauth',
    'http://[::ffff:127.0.0.1]:8080/oauth',
    'https://sub.localhost/oauth',
    'https://svc.local/oauth',
    'https://api.internal/oauth',
    'https://box.localdomain/oauth',
    'https://router.home.arpa/oauth',
    'https://1.2.3.4.in-addr.arpa/oauth',
    'https://intranet/oauth',
    'https://user:pass@linear.app/oauth',
    'https://linear.app\\@evil.example/oauth',
    'https://linear.app/oauth\u202efoo',
    'https://linear.app/oauth\r\nfoo',
    'http://127.0.0.1:0/oauth',
    'javascript:alert(1)',
    'file:///C:/Windows/System32/calc.exe',
    'data:text/html,<h1>hi</h1>',
  ]
  for (const bad of invalidUrls) {
    assert.equal(validateMarketBrowserUrl(bad), null, `Expected rejected URL: ${String(bad)}`)
    assert.equal(
      reexportedValidateMarketBrowserUrl(bad),
      null,
      `Expected re-export rejected URL: ${String(bad)}`,
    )
    assert.equal(authorizationOrigin(bad), null, `Expected null origin: ${String(bad)}`)
  }

  // 3. SafeErrorCode includes permission_browser_failed and parseAdapterObject rejects url field.
  assert.equal(
    toSafeErrorCode(new PreviewError('permission_browser_failed'), 'permission_failed'),
    'permission_browser_failed',
  )
  assert.deepEqual(
    parseAdapterObject(
      {
        v: 1,
        op: 'choose',
        id: 0,
        entry: 'tool-auth',
        request: 'req-auth',
        option: 'accept',
        url: 'https://linear.app/oauth',
      },
      true,
    ),
    { ok: false, id: 0, error: 'unexpected_field' },
  )

  // 4. Local live mapper with open capability: exposes safe server + origin + allow/reject, no leak.
  const localMapper = new MessageMapper('/workspace', true, true)
  const validEntry = makeUrlEntry()
  const localCard = localMapper.permission(validEntry, 'sess-1')
  assert.equal(localCard.unsupported, undefined)
  assert.equal(localCard.quickActions, undefined)
  assert.equal(localCard.form, undefined)
  assert.equal(localCard.questions, undefined)
  assert.equal(localCard.title, 'Linear')
  assert.equal(localCard.detail, '')
  assert.deepEqual(localCard.authorization, {
    server: 'Linear',
    origin: 'https://auth.example.com:8443',
    canOpen: true,
  })
  assert.deepEqual(localCard.options, [
    { id: 'accept', name: 'Allow once', kind: 'allow_once' },
    { id: 'decline', name: 'Decline', kind: 'reject_once' },
  ])
  assert.match(localCard.binding, /^[a-f0-9]{64}$/)
  assertNoCanary(localCard, 'local valid url card')

  // Normal display names, scoped package names, and bare origins are accepted as server labels.
  for (const safeServer of [
    'GitHub MCP',
    'MCP: Linear',
    '线性服务',
    '@linear/mcp-server',
    '@modelcontextprotocol/server-github',
    'https://mcp.linear.app',
  ]) {
    const okCard = localMapper.permission(makeUrlEntry({ server: safeServer }), 'sess-1')
    assert.equal(okCard.unsupported, undefined, `Expected safe server: ${safeServer}`)
    assert.equal(okCard.authorization.server, safeServer)
    assertNoCanary(okCard, `safe server (${safeServer})`)
  }

  // Same origin + same requestId with a different query or fragment must change binding hash.
  const swappedQuery = localMapper.permission(
    makeUrlEntry({
      url: `https://auth.example.com:8443${PATH_CANARY}?state=other-999#${FRAGMENT_CANARY}`,
    }),
    'sess-1',
  )
  const swappedFragment = localMapper.permission(
    makeUrlEntry({
      url: `https://auth.example.com:8443${PATH_CANARY}?${QUERY_CANARY}#other-frag`,
    }),
    'sess-1',
  )
  assert.deepEqual(swappedQuery.authorization, localCard.authorization)
  assert.deepEqual(swappedFragment.authorization, localCard.authorization)
  assert.notEqual(swappedQuery.binding, localCard.binding)
  assert.notEqual(swappedFragment.binding, localCard.binding)
  assert.notEqual(swappedQuery.binding, swappedFragment.binding)
  assertNoCanary(swappedQuery, 'swapped query url card')
  assertNoCanary(swappedFragment, 'swapped fragment url card')

  // 5. Remote / no open capability (default 3rd param false): only reject_once offered, canOpen=false.
  const remoteMapper = new MessageMapper('/workspace', true)
  const remoteCard = remoteMapper.permission(validEntry, 'sess-1')
  assert.equal(remoteCard.unsupported, undefined)
  assert.equal(remoteCard.quickActions, undefined)
  assert.deepEqual(remoteCard.authorization, {
    server: 'Linear',
    origin: 'https://auth.example.com:8443',
    canOpen: false,
  })
  assert.deepEqual(remoteCard.options, [{ id: 'decline', name: 'Decline', kind: 'reject_once' }])
  assert.match(remoteCard.binding, /^[a-f0-9]{64}$/)
  assert.notEqual(remoteCard.binding, localCard.binding)
  assert.equal(sameWireMessage(localCard, remoteCard), false)
  assertNoCanary(remoteCard, 'remote url card')

  // 6. Disallowed URLs even with open capability: origin=null, canOpen=false, reject_once only.
  for (const badUrl of [
    `http://evil.example${PATH_CANARY}?${QUERY_CANARY}`,
    `https://192.168.1.10/oauth?${QUERY_CANARY}`,
    `javascript:alert('${SECRET_CANARY}')`,
  ]) {
    const badCard = localMapper.permission(makeUrlEntry({ url: badUrl }), 'sess-1')
    assert.equal(badCard.unsupported, undefined)
    assert.equal(badCard.quickActions, undefined)
    assert.deepEqual(badCard.authorization, {
      server: 'Linear',
      origin: null,
      canOpen: false,
    })
    assert.deepEqual(badCard.options, [{ id: 'decline', name: 'Decline', kind: 'reject_once' }])
    assert.match(badCard.binding, /^[a-f0-9]{64}$/)
    assertNoCanary(badCard, `bad url card (${badUrl})`)
  }
  // Distinct disallowed URLs still get distinct bindings.
  const badA = localMapper.permission(makeUrlEntry({ url: 'http://evil.example/a' }), 'sess-1')
  const badB = localMapper.permission(makeUrlEntry({ url: 'http://evil.example/b' }), 'sess-1')
  assert.notEqual(badA.binding, badB.binding)

  // 7. Missing valid options or forbidden option kinds -> unsupported + no options + no authorization.
  const unsupportedOptionEntries = [
    makeUrlEntry({ options: [] }),
    makeUrlEntry({ options: [always, deny] }),
    makeUrlEntry({ options: [grant, never] }),
    makeUrlEntry({ options: [grant, notedDeny] }),
    makeUrlEntry({ options: [grant, { ...grant, id: 'accept-2' }, deny] }),
    makeUrlEntry({ options: [grant, deny, { ...deny, id: 'decline-2' }] }),
    makeUrlEntry({ options: [grant], url: `http://evil.example/oauth?${QUERY_CANARY}` }),
  ]
  for (const entry of unsupportedOptionEntries) {
    const card = localMapper.permission(entry, 'sess-1')
    assert.equal(card.unsupported, true)
    assert.deepEqual(card.options, [])
    assert.equal(card.authorization, undefined)
    assert.equal(card.binding, undefined)
    assertNoCanary(card, 'unsupported options card')
  }
  // Remote mapper with allow-only option has no reject_once -> unsupported + no options.
  const remoteNoReject = remoteMapper.permission(makeUrlEntry({ options: [grant] }), 'sess-1')
  assert.equal(remoteNoReject.unsupported, true)
  assert.deepEqual(remoteNoReject.options, [])
  assert.equal(remoteNoReject.authorization, undefined)
  assertNoCanary(remoteNoReject, 'remote allow-only card')

  // 8. Mixed structures -> unsupported + no options + no leak.
  const mixedEntries = [
    makeUrlEntry({ extraElicitation: { fields: [] } }),
    makeUrlEntry({ extraPermission: { plan: { markdown: 'plan', previous: null } } }),
    makeUrlEntry({ extraPermission: { questions: [] } }),
    makeUrlEntry({ extraEntry: { question: 'Choose?' } }),
    makeUrlEntry({ entryElicitation: { kind: 'form', server: 'Linear' } }),
    makeUrlEntry({ entryElicitation: { kind: 'url', server: 'Other', url: 'https://linear.app' } }),
    makeUrlEntry({
      entryElicitation: { kind: 'url', server: 'Linear', url: 'https://linear.app/other' },
    }),
    makeUrlEntry({
      server: `Open https://evil.example/oauth?${QUERY_CANARY}`,
      entryElicitation: undefined,
    }),
    makeUrlEntry({
      server: `https://auth.example.com:8443${PATH_CANARY}`,
      entryElicitation: undefined,
    }),
    makeUrlEntry({
      server: `//evil.example${PATH_CANARY}?${QUERY_CANARY}`,
      entryElicitation: undefined,
    }),
    makeUrlEntry({ server: `${PATH_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `./oauth/${SECRET_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `../${SECRET_CANARY}/token`, entryElicitation: undefined }),
    makeUrlEntry({ server: `oauth/${SECRET_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `auth.example.com${PATH_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `@linear/mcp/${SECRET_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `Linear?${QUERY_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `Linear#${FRAGMENT_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `state=${SECRET_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `Linear%2F${SECRET_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `C:\\Users\\${SECRET_CANARY}`, entryElicitation: undefined }),
    makeUrlEntry({ server: `javascript:alert('${SECRET_CANARY}')`, entryElicitation: undefined }),
    makeUrlEntry({ server: `${SECRET_CANARY}@evil.example`, entryElicitation: undefined }),
  ]
  for (const entry of mixedEntries) {
    const card = localMapper.permission(entry, 'sess-1')
    assert.equal(card.unsupported, true)
    assert.deepEqual(card.options, [])
    assert.equal(card.authorization, undefined)
    assert.equal(card.binding, undefined)
    assertNoCanary(card, 'mixed structure card')
  }

  // Settled URL entry with unsafe path/query server label must also withhold authorization and title.
  for (const unsafeServer of [
    `//evil.example${PATH_CANARY}`,
    `Linear?${QUERY_CANARY}`,
    `Linear#${FRAGMENT_CANARY}`,
    `oauth/${SECRET_CANARY}`,
  ]) {
    const settledUnsafe = localMapper.permission(
      makeUrlEntry({ pending: false, permissionResult: 'withdrawn', server: unsafeServer }),
      'sess-1',
    )
    assert.equal(settledUnsafe.title, '')
    assert.equal(settledUnsafe.authorization, undefined)
    assertNoCanary(settledUnsafe, `settled unsafe server (${unsafeServer})`)
  }

  // 9. Non-live mapper never activates authorization even when 3rd arg is true.
  const nonLiveMapper = new MessageMapper('/workspace', false, true)
  const nonLiveCard = nonLiveMapper.permission(validEntry, 'sess-1')
  assert.equal(nonLiveCard.unsupported, true)
  assert.deepEqual(nonLiveCard.options, [])
  assert.equal(nonLiveCard.authorization, undefined)
  assert.equal(nonLiveCard.binding, undefined)
  assert.equal(nonLiveCard.detail, '')
  assertNoCanary(nonLiveCard, 'non-live pending url card')

  // 10. Settled / historical / rejected / withdrawn URL elicitations never leak raw details.
  for (const permissionResult of [
    { kind: 'allow_once', optionId: 'accept', name: `Open ${MESSAGE_CANARY}` },
    { kind: 'reject_once', optionId: 'decline', name: `Deny ${SECRET_CANARY}` },
    'cancelled',
    'withdrawn',
  ]) {
    const settled = localMapper.permission(
      makeUrlEntry({ pending: false, permissionResult }),
      'sess-1',
    )
    assert.equal(settled.detail, '')
    assert.equal(settled.title, 'Linear')
    assert.equal(settled.answer, undefined)
    assert.deepEqual(settled.authorization, {
      server: 'Linear',
      origin: 'https://auth.example.com:8443',
      canOpen: false,
    })
    assertNoCanary(settled, `settled live url (${JSON.stringify(permissionResult)})`)

    const settledBad = localMapper.permission(
      makeUrlEntry({
        pending: false,
        permissionResult,
        url: `http://evil.example/oauth?${QUERY_CANARY}`,
      }),
      'sess-1',
    )
    assert.deepEqual(settledBad.authorization, {
      server: 'Linear',
      origin: null,
      canOpen: false,
    })
    assertNoCanary(settledBad, `settled bad url (${JSON.stringify(permissionResult)})`)

    const settledNonLive = nonLiveMapper.permission(
      makeUrlEntry({ pending: false, permissionResult }),
      'sess-1',
    )
    assert.equal(settledNonLive.detail, '')
    assert.equal(settledNonLive.authorization, undefined)
    assertNoCanary(settledNonLive, `settled non-live url (${JSON.stringify(permissionResult)})`)
  }

  // 11. Orphaned tool entry with url elicitation and neither permission nor result never leaks body.
  const orphan = localMapper.entry(
    makeUrlEntry({ pending: false, permissionResult: null }),
    'sess-1',
  )
  assert.equal(orphan.kind, 'tool')
  assert.equal(orphan.title, 'Linear')
  assert.equal(orphan.body, '')
  assertNoCanary(orphan, 'orphan url tool entry')

  // 12. Existing normal permission semantics remain intact (quickActions=true on simple permission).
  const normalCard = localMapper.permission(
    {
      id: 'tool-norm',
      kind: 'tool',
      title: 'Run command',
      toolKind: 'execute',
      status: 'pending',
      locations: [],
      content: [],
      rawInput: 'echo ok',
      permission: { requestId: 'req-norm', options: [plainGrant, plainDeny] },
      permissionResult: null,
    },
    'sess-1',
  )
  assert.equal(normalCard.quickActions, true)
  assert.equal(normalCard.authorization, undefined)
  assert.equal(normalCard.detail, 'echo ok')
  assert.deepEqual(normalCard.options, [plainGrant, plainDeny])
  assert.equal(sameWireMessage(normalCard, { ...normalCard }), true)
  assert.equal(
    sameWireMessage(localCard, {
      ...localCard,
      authorization: { ...localCard.authorization, canOpen: false },
    }),
    false,
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [{ module: authUrlMod }, { module: marketMod }, { module: protoMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'authorization-url.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'live-market-calls.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), {
      resolve,
      logLevel: 'silent',
    }),
  ])
  await verifyAuthorizationUrl({
    validateMarketBrowserUrl: authUrlMod.validateMarketBrowserUrl,
    authorizationOrigin: authUrlMod.authorizationOrigin,
    reexportedValidateMarketBrowserUrl: marketMod.validateMarketBrowserUrl,
    sanitizeDeviceVerificationLocation: marketMod.sanitizeDeviceVerificationLocation,
    MessageMapper: protoMod.MessageMapper,
    PreviewError: protoMod.PreviewError,
    toSafeErrorCode: protoMod.toSafeErrorCode,
    sameWireMessage: protoMod.sameWireMessage,
    parseAdapterObject: protoMod.parseAdapterObject,
  })
  console.log('Authorization URL and protocol mapping checks passed.')
}
