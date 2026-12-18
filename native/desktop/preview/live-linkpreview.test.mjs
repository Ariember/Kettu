// Run alone with `node native/desktop/preview/live-linkpreview.test.mjs` or pass bundled modules.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

function makeSessionView(id) {
  return {
    id,
    origin: 'user',
    agentId: 'codex',
    status: 'ready',
    projectPath: '/workspace/repo',
    acpSessionId: null,
    title: 'Docs session',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: null,
    turnStartUsed: null,
    createdAt: 1,
    updatedAt: 2,
    parentId: null,
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
  }
}

export async function verifyLiveLinkpreview(mod) {
  const {
    LinkpreviewService,
    parseSafePreviewUrl,
    extractCompleteUrlsFromEntries,
    projectPlainTextPreview,
  } = mod
  const isPreviewCode = (code) => (err) => err?.name === 'PreviewError' && err?.code === code

  // 1. Pure URL validation: allows public default-port HTTP(S) without query/fragment/userinfo.
  assert.equal(
    parseSafePreviewUrl('https://docs.rust-lang.org/book/'),
    'https://docs.rust-lang.org/book/',
  )
  assert.equal(
    parseSafePreviewUrl('https://DOCS.RUST-LANG.ORG:443/book'),
    'https://docs.rust-lang.org/book',
  )
  assert.equal(parseSafePreviewUrl('http://example.org:80/guide'), 'http://example.org/guide')
  assert.equal(parseSafePreviewUrl('https://example.org'), 'https://example.org/')

  for (const bad of [
    '',
    'not-a-url',
    'file:///etc/passwd',
    'javascript:alert(1)',
    'data:text/html,hi',
    'ftp://example.org/file',
    'https://user:pass@example.org/docs',
    'https://user@example.org/docs',
    'https://example.org/docs?token=secret',
    'https://example.org/docs?',
    'https://example.org/docs#section',
    'https://example.org/docs#',
    'https://example.org:8443/docs',
    'http://example.org:443/docs',
    'https://example.org:80/docs',
    'http://127.0.0.1/admin',
    'https://10.0.0.1/internal',
    'https://[::1]/local',
    'http://localhost/app',
    'https://sub.localhost/app',
    'https://printer.local/status',
    'https://wiki.internal/secret',
    'https://router.lan/config',
    'https://hidden.onion/page',
    'https://app.test/dev',
    'https://site.invalid/x',
    'https://singlelabel/path',
    'https://example.org./path',
    'https://example.org/oauth/authorize',
    'https://example.org/reset-password/abc',
    'https://example.org/webhooks/123',
    'https://example.org/docs/sk-secret-123',
    'https://example.org/docs\n',
    ' https://example.org/docs',
    'https://example.org/docs/<redacted>',
    `https://example.org/${'a'.repeat(2100)}`,
  ]) {
    assert.equal(parseSafePreviewUrl(bad), null, `must reject URL: ${bad}`)
  }

  // 2. Complete URL extraction never falls back to substring matching.
  const extracted = extractCompleteUrlsFromEntries([
    {
      kind: 'agent',
      id: 'e1',
      markdown: [
        'See [Rust Book](https://docs.rust-lang.org/book/ch01.html "Title").',
        'Also check https://example.org/docs/subpage and https://example.org/secret?token=abc.',
        'With fragment https://example.org/guide#part1.',
        '中文句号测试 https://example.org/cn-guide。',
      ].join('\n'),
      attachments: [],
      streaming: false,
    },
  ])
  assert.equal(extracted.has('https://docs.rust-lang.org/book/ch01.html'), true)
  assert.equal(extracted.has('https://example.org/docs/subpage'), true)
  assert.equal(extracted.has('https://example.org/cn-guide'), true)
  assert.equal(extracted.has('https://example.org/docs'), false) // no prefix/substring match
  assert.equal(extracted.has('https://example.org/secret'), false) // query URL never stripped to match
  assert.equal(extracted.has('https://example.org/guide'), false) // fragment URL never stripped to match

  // 3. Plain-text whitelist projection strips HTML/media/footer.image and handles unavailable.
  const projected = projectPlainTextPreview(
    {
      ok: true,
      card: {
        template: 'media-banner',
        label: 'docs.rust-lang.org',
        end: 'Article',
        title: '<b>The Rust Programming Language</b>\u0007',
        body: '<script>alert(1)</script> Learn Rust step by step.',
        icon: 'globe',
        media: { src: 'data:image/png;base64,AAAA', alt: 'cover' },
        footer: {
          text: 'Rust Docs',
          secondary: 'docs.rust-lang.org',
          image: 'data:image/png;base64,BBBB',
        },
        badges: [{ text: 'ignored' }],
      },
    },
    'docs.rust-lang.org',
  )
  assert.deepEqual(projected, {
    status: 'ok',
    preview: {
      title: 'The Rust Programming Language',
      description: 'alert(1) Learn Rust step by step.',
      siteName: 'Rust Docs',
      host: 'docs.rust-lang.org',
      kind: 'Article',
    },
  })
  assert.equal('media' in projected.preview, false)
  assert.equal('image' in projected.preview, false)
  assert.equal('footer' in projected.preview, false)
  assert.deepEqual(projectPlainTextPreview({ ok: false }, 'example.org'), { status: 'unavailable' })
  assert.deepEqual(
    projectPlainTextPreview({ ok: true, card: { title: '<b></b>' } }, 'example.org'),
    { status: 'unavailable' },
  )

  // 4. End-to-end mocked service checks (zero real network).
  const calls = []
  let webLinkPreviews = true
  let synced = true
  let previewImpl = async () => ({
    ok: true,
    card: {
      template: 'media-banner',
      label: 'docs.rust-lang.org',
      end: 'Article',
      title: 'The Rust Book',
      body: 'Official guide to Rust.',
      media: { src: 'data:image/png;base64,SECRET_IMG', alt: 'banner' },
      footer: { text: 'Rust', image: 'data:image/png;base64,FAVICON' },
    },
  })

  const entriesPage1 = [
    {
      kind: 'agent',
      id: 'm2',
      markdown:
        'Read [Rust Book](https://docs.rust-lang.org/book/ch01.html) and https://example.org/docs/subpage',
      attachments: [],
      streaming: false,
    },
  ]
  const entriesOlder = [
    {
      kind: 'user',
      id: 'm1',
      content: [{ type: 'text', text: 'Earlier link: https://example.org/older-page' }],
    },
  ]

  const context = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'sessions.snapshot') {
          return {
            session: makeSessionView(params.sessionId),
            entries: entriesPage1,
            seq: 2,
            older: 1,
            plan: null,
          }
        }
        if (method === 'sessions.page') {
          return { entries: entriesOlder, older: null }
        }
        if (method === 'links.preview') {
          return previewImpl(params)
        }
        throw new Error(`Unexpected RPC: ${method}`)
      },
    },
    session: (id) => {
      if (id !== 0) {
        const err = new Error('session_not_started')
        err.name = 'PreviewError'
        err.code = 'session_not_started'
        throw err
      }
      return 'sess-1'
    },
    listed: (sid) => sid === 'sess-1',
    recoverySession: (id) => (synced && id === 0 ? makeSessionView('sess-1') : undefined),
  }
  const settings = {
    snapshot: () => ({ thread: { webLinkPreviews } }),
  }
  const service = new LinkpreviewService(context, settings)

  // Happy path: seen URL in latest snapshot -> contacts links.preview and returns plain text only.
  const okReply = await service.handle(0, 1, {
    action: 'preview',
    url: 'https://docs.rust-lang.org/book/ch01.html',
  })
  assert.deepEqual(okReply, {
    status: 'ok',
    preview: {
      title: 'The Rust Book',
      description: 'Official guide to Rust.',
      siteName: 'Rust',
      host: 'docs.rust-lang.org',
      kind: 'Article',
    },
  })
  assert.deepEqual(calls, [
    ['sessions.snapshot', { sessionId: 'sess-1' }],
    ['links.preview', { url: 'https://docs.rust-lang.org/book/ch01.html' }],
  ])

  // Happy path: seen URL in older page -> walks sessions.page once and succeeds.
  calls.length = 0
  const olderReply = await service.handle(0, 2, {
    action: 'preview',
    url: 'https://example.org/older-page',
  })
  assert.equal(olderReply.status, 'ok')
  assert.deepEqual(calls, [
    ['sessions.snapshot', { sessionId: 'sess-1' }],
    ['sessions.page', { sessionId: 'sess-1', before: 1 }],
    ['links.preview', { url: 'https://example.org/older-page' }],
  ])

  // Substring URL NOT seen as complete URL -> rejected BEFORE links.preview!
  calls.length = 0
  await assert.rejects(
    () => service.handle(0, 3, { action: 'preview', url: 'https://example.org/docs' }),
    isPreviewCode('invalid_request'),
  )
  assert.equal(
    calls.some(([m]) => m === 'links.preview'),
    false,
  )

  // Unseen external URL -> rejected BEFORE links.preview!
  calls.length = 0
  await assert.rejects(
    () => service.handle(0, 4, { action: 'preview', url: 'https://example.org/never-seen' }),
    isPreviewCode('invalid_request'),
  )
  assert.equal(
    calls.some(([m]) => m === 'links.preview'),
    false,
  )

  // Disabled preference -> rejected immediately with zero host RPCs.
  calls.length = 0
  webLinkPreviews = false
  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    isPreviewCode('operation_restricted'),
  )
  assert.equal(calls.length, 0)
  webLinkPreviews = true

  // Unsynced/detached session -> rejected immediately with zero host RPCs.
  calls.length = 0
  synced = false
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    isPreviewCode('session_not_started'),
  )
  assert.equal(calls.length, 0)
  synced = true

  // Query/credential/local URLs -> rejected before touching sessions.snapshot or links.preview.
  for (const unsafeUrl of [
    'https://docs.rust-lang.org/book/ch01.html?ref=1',
    'https://docs.rust-lang.org/book/ch01.html#top',
    'https://user@docs.rust-lang.org/book/ch01.html',
    'http://127.0.0.1/secret',
    'file:///etc/passwd',
  ]) {
    calls.length = 0
    await assert.rejects(
      () => service.handle(0, 7, { action: 'preview', url: unsafeUrl }),
      isPreviewCode('invalid_request'),
    )
    assert.equal(calls.length, 0)
  }

  // Host `{ ok: false }` -> clean unavailable status (never fakes success).
  previewImpl = async () => ({ ok: false })
  const unavailable = await service.handle(0, 8, {
    action: 'preview',
    url: 'https://docs.rust-lang.org/book/ch01.html',
  })
  assert.deepEqual(unavailable, { status: 'unavailable' })

  // Host rejection propagates as error rather than silent empty success.
  previewImpl = async () => {
    throw new Error('network_timeout')
  }
  await assert.rejects(
    () =>
      service.handle(0, 9, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    /network_timeout/,
  )

  // Preference disabled mid-flight (during sessions.snapshot) aborts before calling links.preview.
  calls.length = 0
  let disableDuringSnapshot = true
  const midFlightContext = {
    ...context,
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'sessions.snapshot') {
          if (disableDuringSnapshot) webLinkPreviews = false
          return {
            session: makeSessionView(params.sessionId),
            entries: entriesPage1,
            seq: 2,
            older: null,
            plan: null,
          }
        }
        throw new Error(`Must not call ${method} after toggle off`)
      },
    },
  }
  const midFlightService = new LinkpreviewService(midFlightContext, settings)
  await assert.rejects(
    () =>
      midFlightService.handle(0, 10, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    isPreviewCode('operation_restricted'),
  )
  assert.deepEqual(calls, [['sessions.snapshot', { sessionId: 'sess-1' }]])
  disableDuringSnapshot = false
  webLinkPreviews = true
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: linkpreviewMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-linkpreview.ts'),
    opts,
  )
  await verifyLiveLinkpreview(linkpreviewMod)
  console.log('Live linkpreview checks passed.')
}
