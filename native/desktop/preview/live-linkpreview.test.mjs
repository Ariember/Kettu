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
    extractCompleteUrlsFromText,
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
  const extracted = extractCompleteUrlsFromText(
    [
      'See [Rust Book](https://docs.rust-lang.org/book/ch01.html "Title").',
      'Also check https://example.org/docs/subpage and https://example.org/secret?token=abc.',
      'With fragment https://example.org/guide#part1.',
      '中文句号测试 https://example.org/cn-guide。',
    ].join('\n'),
  )
  assert.equal(extracted.has('https://docs.rust-lang.org/book/ch01.html'), true)
  assert.equal(extracted.has('https://example.org/docs/subpage'), true)
  assert.equal(extracted.has('https://example.org/cn-guide'), true)
  assert.equal(extracted.has('https://example.org/docs'), false)
  assert.equal(extracted.has('https://example.org/secret'), false)
  assert.equal(extracted.has('https://example.org/guide'), false)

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

  // 4. End-to-end mocked service checks (zero real network, zero history RPCs).
  const calls = []
  let webLinkPreviews = true
  let synced = true
  let boundSessionId = 'sess-1'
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

  // Simulated GPUI painted messages (user + assistant readable text only; tool is excluded).
  const paintedMessages = [
    {
      kind: 'assistant',
      text: 'Read [Rust Book](https://docs.rust-lang.org/book/ch01.html) and https://example.org/docs/subpage',
    },
    { kind: 'user', text: 'Very old paged link: https://example.org/very-old-paged' },
    { kind: 'tool', body: 'Hidden tool output https://example.org/tool-only' },
  ]

  const context = {
    port: {
      async request(method, params) {
        calls.push([method, params])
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
      return boundSessionId
    },
    listed: (sid) => sid === 'sess-1' || sid === 'sess-2',
    recoverySession: (id) => (synced && id === 0 ? makeSessionView(boundSessionId) : undefined),
    paintedLinkMatch: (id, matchText) => {
      if (!synced || id !== 0) return false
      return paintedMessages.some(
        (m) => (m.kind === 'user' || m.kind === 'assistant') && m.text && matchText(m.text),
      )
    },
  }
  const settings = {
    snapshot: () => ({ thread: { webLinkPreviews } }),
  }
  const service = new LinkpreviewService(context, settings)

  // Happy path: painted assistant URL -> ONLY links.preview RPC (zero snapshot/page RPCs).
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
  assert.deepEqual(calls, [['links.preview', { url: 'https://docs.rust-lang.org/book/ch01.html' }]])

  // Happy path: very old user message already painted in GPUI -> ONLY links.preview RPC.
  calls.length = 0
  const oldReply = await service.handle(0, 2, {
    action: 'preview',
    url: 'https://example.org/very-old-paged',
  })
  assert.equal(oldReply.status, 'ok')
  assert.deepEqual(calls, [['links.preview', { url: 'https://example.org/very-old-paged' }]])

  // Substring URL, hidden tool URL, and unseen URL -> rejected with ZERO RPCs.
  for (const blocked of [
    'https://example.org/docs',
    'https://example.org/tool-only',
    'https://example.org/never-seen',
  ]) {
    calls.length = 0
    await assert.rejects(
      () => service.handle(0, 3, { action: 'preview', url: blocked }),
      isPreviewCode('invalid_request'),
    )
    assert.equal(calls.length, 0)
  }

  // Missing paintedLinkMatch callback -> conservatively rejected with ZERO RPCs.
  calls.length = 0
  const noCallbackService = new LinkpreviewService(
    { ...context, paintedLinkMatch: undefined },
    settings,
  )
  await assert.rejects(
    () =>
      noCallbackService.handle(0, 4, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    isPreviewCode('session_not_started'),
  )
  assert.equal(calls.length, 0)

  // Disabled preference -> rejected immediately with ZERO RPCs.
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

  // Unsynced/detached session -> rejected immediately with ZERO RPCs.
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

  // Query/credential/local URLs -> rejected with ZERO RPCs.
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

  // Preference disabled or session switched mid-flight during links.preview -> rejects cleanly.
  previewImpl = async () => {
    webLinkPreviews = false
    return {
      ok: true,
      card: { title: 'Should be discarded', label: 'docs.rust-lang.org' },
    }
  }
  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    isPreviewCode('operation_restricted'),
  )
  webLinkPreviews = true

  previewImpl = async () => {
    boundSessionId = 'sess-2'
    return {
      ok: true,
      card: { title: 'Should be discarded', label: 'docs.rust-lang.org' },
    }
  }
  await assert.rejects(
    () =>
      service.handle(0, 11, {
        action: 'preview',
        url: 'https://docs.rust-lang.org/book/ch01.html',
      }),
    isPreviewCode('session_not_started'),
  )
  boundSessionId = 'sess-1'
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
