// Run alone with `node native/desktop/preview/live-review-html.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import path from 'node:path'

const HEX_A = 'a'.repeat(64)
const HEX_B = 'b'.repeat(64)
const HEX_C = 'c'.repeat(64)
const TOKEN_A = '1'.repeat(64)
const TOKEN_B = '2'.repeat(64)
const SECRET = 'sk-html-window-secret-424242'

function anchorOf(sessionId, entryId) {
  return createHash('sha256')
    .update(JSON.stringify([sessionId, entryId]))
    .digest('hex')
}

function makeStubCodec() {
  const calls = []
  let seq = 0
  return {
    calls,
    codec: {
      buildGenUiWindow(input) {
        calls.push(['build', input])
        seq += 1
        const bridgeToken = seq % 2 === 1 ? TOKEN_A : TOKEN_B
        return {
          document: `<!doctype html><html><body>shell:${input.theme}:${input.locale}</body></html>`,
          bridgeToken,
        }
      },
      parseGenUiWindowResult(raw) {
        calls.push(['parse', raw])
        if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
        if (raw.kind === 'cancel' || raw.kind === 'dismiss') return { kind: raw.kind }
        if (raw.kind === 'save' && raw.state && typeof raw.state === 'object') {
          return { kind: 'save', state: raw.state }
        }
        if (
          raw.kind === 'submit' &&
          typeof raw.action === 'string' &&
          raw.state &&
          typeof raw.state === 'object'
        ) {
          return {
            kind: 'submit',
            action: raw.action,
            ...(raw.label !== undefined ? { label: raw.label } : {}),
            ...(raw.summary !== undefined ? { summary: raw.summary } : {}),
            state: raw.state,
            ...(raw.payload !== undefined ? { payload: raw.payload } : {}),
          }
        }
        return null
      },
    },
  }
}

function makeHtmlEntry(id, overrides = {}) {
  return {
    kind: 'genui',
    id,
    format: 1,
    mode: 'html',
    title: 'Interactive HTML Card',
    interaction: 'blocking',
    status: 'waiting',
    html: '<div><canvas id="c"></canvas><script>window.kettuGenUi.setState({ x: 1 })</script></div>',
    fallbackMarkdown: 'Fallback text.',
    state: { x: 0 },
    after: null,
    ...overrides,
  }
}

export function verifyLiveReviewHtml(
  LiveReviewHtmlManager,
  parseHtmlReviewRequest,
  projectReviewEntry,
) {
  // 1. Strict request parser rejects unexpected fields and invalid shapes.
  assert.equal(parseHtmlReviewRequest({ action: 'decide' }), undefined)
  assert.throws(
    () =>
      parseHtmlReviewRequest({
        action: 'openHtml',
        anchor: HEX_A,
        digest: HEX_B,
        theme: 'dark',
        locale: 'zh',
        url: 'https://example.com',
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  assert.throws(
    () =>
      parseHtmlReviewRequest({
        action: 'openHtml',
        anchor: HEX_A,
        digest: HEX_B,
        theme: 'sepia',
        locale: 'zh',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.throws(
    () =>
      parseHtmlReviewRequest({
        action: 'openHtml',
        anchor: HEX_A,
        digest: HEX_B,
        theme: 'light',
        locale: 'fr',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.throws(
    () =>
      parseHtmlReviewRequest({
        action: 'answerHtml',
        anchor: HEX_A,
        digest: HEX_B,
        handle: 'NOT-HEX',
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  // Obsolete secondary-confirmation `confirmed` field is rejected as unexpected_field.
  assert.throws(
    () =>
      parseHtmlReviewRequest({
        action: 'answerHtml',
        anchor: HEX_A,
        digest: HEX_B,
        handle: HEX_C,
        confirmed: true,
        result: { kind: 'dismiss' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  assert.throws(
    () =>
      parseHtmlReviewRequest({
        action: 'cancelHtml',
        anchor: HEX_A,
        digest: HEX_B,
        handle: HEX_C,
        extra: 1,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  // 2. Fail-closed by default when allowLocalHtmlWindow is not explicitly true.
  const { calls: deniedCalls, codec: deniedCodec } = makeStubCodec()
  const deniedMgr = new LiveReviewHtmlManager({ codec: deniedCodec })
  const entry1 = makeHtmlEntry('entry-html-1')
  const proj1 = projectReviewEntry(entry1).review
  const anchor1 = anchorOf('sess-1', entry1.id)
  assert.throws(
    () =>
      deniedMgr.open({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'openHtml',
          anchor: anchor1,
          digest: proj1.digest,
          theme: 'dark',
          locale: 'zh',
        }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.throws(
    () =>
      deniedMgr.cancel({
        rowId: 0,
        req: parseHtmlReviewRequest({
          action: 'cancelHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: HEX_C,
        }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(deniedCalls.length, 0, 'unauthorized openHtml must never build document')

  // 3. Explicit local Windows manager: open -> save/submit/dismiss, one-time use, TTL, maxHandles.
  let nowMs = 1_000_000
  const { calls, codec } = makeStubCodec()
  const mgr = new LiveReviewHtmlManager({
    allowLocalHtmlWindow: true,
    ttlMs: 5_000,
    maxHandles: 2,
    now: () => nowMs,
    codec,
  })

  const opened1 = mgr.open({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: anchor1,
    entryId: entry1.id,
    entry: entry1,
    projected: proj1,
    req: parseHtmlReviewRequest({
      action: 'openHtml',
      anchor: anchor1,
      digest: proj1.digest,
      theme: 'dark',
      locale: 'zh',
    }),
  })
  assert.equal(opened1.ok, true)
  assert.equal(opened1.window, true)
  assert.equal(opened1.anchor, anchor1)
  assert.equal(opened1.digest, proj1.digest)
  assert.match(opened1.handle, /^[a-f0-9]{64}$/)
  assert.equal(opened1.bridgeToken, TOKEN_A)
  assert.notEqual(opened1.handle, opened1.bridgeToken)
  assert.equal(mgr.activeHandleCount(), 1)

  // Cancel result is rejected by answerHtml without consuming the handle.
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: { kind: 'cancel' },
        }),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.equal(mgr.activeHandleCount(), 1)

  // Defense-in-depth rejects invalid action, dangerous keys, or empty label even if codec returns them.
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: { kind: 'submit', action: '__proto__', state: { x: 2 } },
        }),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: { kind: 'submit', action: 'apply', label: '', state: { x: 2 } },
        }),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: {
            kind: 'save',
            state: JSON.parse('{"__proto__":{"polluted":true}}'),
          },
        }),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  assert.equal(mgr.activeHandleCount(), 1)

  // Cross-row / cross-session / cross-entry mismatch fails with conflict without deleting real handle.
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 1,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: { kind: 'save', state: { x: 2 } },
        }),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-other',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: { kind: 'save', state: { x: 2 } },
        }),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(mgr.activeHandleCount(), 1)

  // Direct save without secondary confirmed flag consumes handle once; replay immediately fails with conflict.
  const verifiedSave = mgr.consumeForAnswer({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: anchor1,
    entryId: entry1.id,
    entry: entry1,
    projected: proj1,
    req: parseHtmlReviewRequest({
      action: 'answerHtml',
      anchor: anchor1,
      digest: proj1.digest,
      handle: opened1.handle,
      result: { kind: 'save', state: { x: 7 } },
    }),
  })
  assert.deepEqual(verifiedSave, { kind: 'save', state: { x: 7 } })
  assert.equal(mgr.activeHandleCount(), 0)
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: opened1.handle,
          result: { kind: 'save', state: { x: 7 } },
        }),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 4. Same-card reopen replaces old handle; maxHandles=2 blocks a 3rd distinct card until expiry/cancel.
  const reopenA = mgr.open({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: anchor1,
    entryId: entry1.id,
    entry: entry1,
    projected: proj1,
    req: parseHtmlReviewRequest({
      action: 'openHtml',
      anchor: anchor1,
      digest: proj1.digest,
      theme: 'light',
      locale: 'en',
    }),
  })
  const reopenB = mgr.open({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: anchor1,
    entryId: entry1.id,
    entry: entry1,
    projected: proj1,
    req: parseHtmlReviewRequest({
      action: 'openHtml',
      anchor: anchor1,
      digest: proj1.digest,
      theme: 'light',
      locale: 'en',
    }),
  })
  assert.notEqual(reopenA.handle, reopenB.handle)
  assert.equal(mgr.activeHandleCount(), 1)
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: reopenA.handle,
          result: { kind: 'dismiss' },
        }),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  const entry2 = makeHtmlEntry('entry-html-2')
  const proj2 = projectReviewEntry(entry2).review
  const anchor2 = anchorOf('sess-1', entry2.id)
  const opened2 = mgr.open({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: anchor2,
    entryId: entry2.id,
    entry: entry2,
    projected: proj2,
    req: parseHtmlReviewRequest({
      action: 'openHtml',
      anchor: anchor2,
      digest: proj2.digest,
      theme: 'dark',
      locale: 'zh',
    }),
  })
  assert.equal(mgr.activeHandleCount(), 2)

  const entry3 = makeHtmlEntry('entry-html-3')
  const proj3 = projectReviewEntry(entry3).review
  const anchor3 = anchorOf('sess-1', entry3.id)
  assert.throws(
    () =>
      mgr.open({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor3,
        entryId: entry3.id,
        entry: entry3,
        projected: proj3,
        req: parseHtmlReviewRequest({
          action: 'openHtml',
          anchor: anchor3,
          digest: proj3.digest,
          theme: 'dark',
          locale: 'zh',
        }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Cross-row cancelHtml fails with conflict without deleting opened2.
  assert.throws(
    () =>
      mgr.cancel({
        rowId: 1,
        req: parseHtmlReviewRequest({
          action: 'cancelHtml',
          anchor: anchor2,
          digest: proj2.digest,
          handle: opened2.handle,
        }),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(mgr.activeHandleCount(), 2)

  // Valid cancelHtml frees slot and prevents answerHtml on that handle.
  assert.deepEqual(
    mgr.cancel({
      rowId: 0,
      req: parseHtmlReviewRequest({
        action: 'cancelHtml',
        anchor: anchor2,
        digest: proj2.digest,
        handle: opened2.handle,
      }),
    }),
    { ok: true, cancelled: true, anchor: anchor2, digest: proj2.digest },
  )
  assert.equal(mgr.activeHandleCount(), 1)

  // TTL expiration invalidates reopenB and frees slot.
  nowMs += 5_001
  assert.equal(mgr.activeHandleCount(), 0)
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: anchor1,
          digest: proj1.digest,
          handle: reopenB.handle,
          result: { kind: 'dismiss' },
        }),
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 5. Rejects external <script src>, settled HTML cards, and non-HTML cards.
  const externalScriptEntry = makeHtmlEntry('entry-html-ext', {
    html: '<script src="https://evil.example/x.js"></script>',
  })
  const extProj = projectReviewEntry(externalScriptEntry).review
  assert.throws(
    () =>
      mgr.open({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchorOf('sess-1', externalScriptEntry.id),
        entryId: externalScriptEntry.id,
        entry: externalScriptEntry,
        projected: extProj,
        req: parseHtmlReviewRequest({
          action: 'openHtml',
          anchor: anchorOf('sess-1', externalScriptEntry.id),
          digest: extProj.digest,
          theme: 'dark',
          locale: 'en',
        }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Settled (submitted/dismissed) HTML cards open read-only and refuse answerHtml; error cards stay blocked.
  const settledEntry = makeHtmlEntry('entry-html-done', { status: 'submitted' })
  const settledProj = projectReviewEntry(settledEntry).review
  const settledAnchor = anchorOf('sess-1', settledEntry.id)
  const openedSettled = mgr.open({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: settledAnchor,
    entryId: settledEntry.id,
    entry: settledEntry,
    projected: settledProj,
    req: parseHtmlReviewRequest({
      action: 'openHtml',
      anchor: settledAnchor,
      digest: settledProj.digest,
      theme: 'dark',
      locale: 'en',
    }),
  })
  assert.equal(openedSettled.ok, true)
  assert.equal(openedSettled.readOnly, true)
  assert.throws(
    () =>
      mgr.consumeForAnswer({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: settledAnchor,
        entryId: settledEntry.id,
        entry: settledEntry,
        projected: settledProj,
        req: parseHtmlReviewRequest({
          action: 'answerHtml',
          anchor: settledAnchor,
          digest: settledProj.digest,
          handle: openedSettled.handle,
          result: { kind: 'dismiss' },
        }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  mgr.cancel({
    rowId: 0,
    req: parseHtmlReviewRequest({
      action: 'cancelHtml',
      anchor: settledAnchor,
      digest: settledProj.digest,
      handle: openedSettled.handle,
    }),
  })

  const errorEntry = makeHtmlEntry('entry-html-err', { status: 'error' })
  const errorProj = projectReviewEntry(errorEntry).review
  assert.throws(
    () =>
      mgr.open({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchorOf('sess-1', errorEntry.id),
        entryId: errorEntry.id,
        entry: errorEntry,
        projected: errorProj,
        req: parseHtmlReviewRequest({
          action: 'openHtml',
          anchor: anchorOf('sess-1', errorEntry.id),
          digest: errorProj.digest,
          theme: 'dark',
          locale: 'en',
        }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 6. Codec exceptions or invalid bridgeToken/document never leak raw secrets.
  const faultyMgr = new LiveReviewHtmlManager({
    allowLocalHtmlWindow: true,
    codec: {
      buildGenUiWindow() {
        throw new Error(`boom ${SECRET}`)
      },
      parseGenUiWindowResult: () => null,
    },
  })
  assert.throws(
    () =>
      faultyMgr.open({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'openHtml',
          anchor: anchor1,
          digest: proj1.digest,
          theme: 'dark',
          locale: 'zh',
        }),
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!String(err.message).includes(SECRET))
      return true
    },
  )

  const badTokenMgr = new LiveReviewHtmlManager({
    allowLocalHtmlWindow: true,
    codec: {
      buildGenUiWindow: () => ({ document: '<html></html>', bridgeToken: 'short-token' }),
      parseGenUiWindowResult: () => null,
    },
  })
  assert.throws(
    () =>
      badTokenMgr.open({
        rowId: 0,
        sessionId: 'sess-1',
        anchor: anchor1,
        entryId: entry1.id,
        entry: entry1,
        projected: proj1,
        req: parseHtmlReviewRequest({
          action: 'openHtml',
          anchor: anchor1,
          digest: proj1.digest,
          theme: 'dark',
          locale: 'zh',
        }),
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )

  // 7. Close clears all active handles and blocks further operations.
  const openBeforeClose = mgr.open({
    rowId: 0,
    sessionId: 'sess-1',
    anchor: anchor3,
    entryId: entry3.id,
    entry: entry3,
    projected: proj3,
    req: parseHtmlReviewRequest({
      action: 'openHtml',
      anchor: anchor3,
      digest: proj3.digest,
      theme: 'light',
      locale: 'zh',
    }),
  })
  assert.ok(openBeforeClose.handle)
  assert.equal(mgr.activeHandleCount(), 1)
  mgr.close()
  assert.equal(mgr.activeHandleCount(), 0)
  assert.throws(
    () =>
      mgr.cancel({
        rowId: 0,
        req: parseHtmlReviewRequest({
          action: 'cancelHtml',
          anchor: anchor3,
          digest: proj3.digest,
          handle: openBeforeClose.handle,
        }),
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  assert.ok(calls.length > 0)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: htmlMod }, { module: entriesMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-review-html.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'review-entries.ts'), opts),
  ])
  verifyLiveReviewHtml(
    htmlMod.LiveReviewHtmlManager,
    htmlMod.parseHtmlReviewRequest,
    entriesMod.projectReviewEntry,
  )
  console.log('Live review HTML checks passed.')
}
