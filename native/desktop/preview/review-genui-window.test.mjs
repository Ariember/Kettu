// Run alone with `node native/desktop/preview/review-genui-window.test.mjs`.
import assert from 'node:assert/strict'
import path from 'node:path'
import vm from 'node:vm'

const HEX_64_RE = /^[a-f0-9]{64}$/

function extractParentScript(doc) {
  const matches = [...doc.matchAll(/<script>([\s\S]*?)<\/script>/g)]
  assert.equal(matches.length, 1, 'parent shell must contain exactly one <script> tag')
  return matches[0][1]
}

function extractParentConfig(script) {
  const match = /var CFG = (\{[\s\S]*?\});\n/.exec(script)
  assert.ok(match, 'parent shell script must embed structured JSON CFG')
  return JSON.parse(match[1])
}

/**
 * Executes the trusted parent shell script inside an isolated Node `vm` realm with a minimal
 * mock DOM and optional `window.chrome.webview.postMessage` bridge.
 */
function bootParentShell(doc, options = {}) {
  const { withBridge = true, throwOnPost = false } = options
  const script = extractParentScript(doc)
  const cfg = extractParentConfig(script)

  const posted = []
  const listeners = { message: [], saveClick: [], cancelClick: [] }
  const childWindow = {}

  const frameEl = {
    srcdoc: '',
    contentWindow: childWindow,
  }
  const statusEl = {
    textContent: '',
    attrs: {},
    setAttribute(name, value) {
      this.attrs[name] = value
    },
    getAttribute(name) {
      return this.attrs[name]
    },
  }
  const saveBtn = {
    disabled: false,
    addEventListener(type, fn) {
      if (type === 'click') listeners.saveClick.push(fn)
    },
  }
  const cancelBtn = {
    disabled: false,
    addEventListener(type, fn) {
      if (type === 'click') listeners.cancelClick.push(fn)
    },
  }

  const elements = {
    'card-frame': frameEl,
    'shell-status': statusEl,
    'save-btn': saveBtn,
    'cancel-btn': cancelBtn,
  }

  const forbiddenAccess = []
  const trap = (name) =>
    new Proxy(
      {},
      {
        get(_t, prop) {
          forbiddenAccess.push(`${name}.${String(prop)}`)
          return () => {
            forbiddenAccess.push(`${name}.${String(prop)}()`)
          }
        },
        set(_t, prop) {
          forbiddenAccess.push(`${name}.${String(prop)}=`)
          return true
        },
      },
    )

  const sandbox = {
    TextEncoder,
    document: {
      getElementById(id) {
        if (id === 'controls') return { offsetHeight: 52 }
        return elements[id] ?? null
      },
      write() {
        forbiddenAccess.push('document.write')
      },
    },
    localStorage: trap('localStorage'),
    sessionStorage: trap('sessionStorage'),
    location: trap('location'),
    history: trap('history'),
    console: trap('console'),
    fetch() {
      forbiddenAccess.push('fetch')
    },
    XMLHttpRequest: function XMLHttpRequest() {
      forbiddenAccess.push('XMLHttpRequest')
    },
    WebSocket: function WebSocket() {
      forbiddenAccess.push('WebSocket')
    },
  }

  const win = {
    requestAnimationFrame: (fn) => fn(),
    addEventListener(type, fn) {
      if (type === 'message') listeners.message.push(fn)
    },
  }
  if (withBridge) {
    win.chrome = {
      webview: {
        postMessage(raw) {
          if (throwOnPost) throw new Error('native bridge boom')
          posted.push(raw)
        },
      },
    }
  }
  sandbox.window = win
  const initialWindowKeys = new Set(Object.keys(win))

  const context = vm.createContext(sandbox)
  vm.runInContext(script, context)

  return {
    cfg,
    frameEl,
    statusEl,
    saveBtn,
    cancelBtn,
    posted,
    forbiddenAccess,
    childWindow,
    addedWindowKeys: () => Object.keys(win).filter((k) => !initialWindowKeys.has(k)),
    clickSave() {
      for (const fn of listeners.saveClick) fn()
    },
    clickCancel() {
      for (const fn of listeners.cancelClick) fn()
    },
    dispatchMessage({ source = childWindow, origin = 'null', dataJson, rawData }) {
      const data = dataJson !== undefined ? vm.runInContext(`(${dataJson})`, context) : rawData
      for (const fn of listeners.message) fn({ source, origin, data })
    },
  }
}

export function verifyReviewGenUiWindow(
  buildGenUiWindow,
  parseGenUiWindowResult,
  buildDecisionPreviewWindow,
) {
  // 1. Structure, themes, locales, strict offline CSP, iframe lockdown, and independent tokens.
  const builtDarkZh = buildGenUiWindow({
    html: '<div id="app">Hello</div><script>window.kettuGenUi.setState({ count: 1 })</script>',
    state: { count: 0, label: '中文 🎉\n第二行', tags: ['a', 'b'], flag: true, empty: null },
    theme: 'dark',
    locale: 'zh',
  })
  assert.match(builtDarkZh.bridgeToken, HEX_64_RE)
  assert.ok(builtDarkZh.document.includes('<html lang="zh-CN" data-theme="dark">'))
  assert.ok(builtDarkZh.document.includes('保存并关闭'))
  assert.ok(builtDarkZh.document.includes('取消'))
  assert.ok(builtDarkZh.document.includes('Oinas'))
  assert.ok(builtDarkZh.document.includes('--bg-app: #141416;'))
  assert.ok(builtDarkZh.document.includes('--bg-surface: #212124;'))
  assert.ok(builtDarkZh.document.includes('sandbox="allow-scripts"'))
  assert.ok(!builtDarkZh.document.includes('allow-same-origin'))
  assert.ok(!builtDarkZh.document.includes('allow-downloads'))
  assert.ok(!builtDarkZh.document.includes('allow-popups'))
  assert.ok(!builtDarkZh.document.includes('allow-top-navigation'))
  assert.ok(!builtDarkZh.document.includes('allow-forms'))
  assert.ok(!builtDarkZh.document.includes('allow-modals'))
  assert.ok(builtDarkZh.document.includes('referrerpolicy="no-referrer"'))
  assert.ok(builtDarkZh.document.includes("camera 'none'"))
  assert.ok(builtDarkZh.document.includes("clipboard-read 'none'"))
  assert.ok(builtDarkZh.document.includes("usb 'none'"))
  assert.ok(!builtDarkZh.document.includes('web-share'))
  assert.ok(builtDarkZh.document.includes("default-src 'none'"))
  assert.ok(builtDarkZh.document.includes("connect-src 'none'"))
  assert.ok(builtDarkZh.document.includes("form-action 'none'"))
  assert.ok(builtDarkZh.document.includes("base-uri 'none'"))
  assert.ok(builtDarkZh.document.includes("frame-src 'none'"))
  assert.ok(builtDarkZh.document.includes("object-src 'none'"))
  assert.ok(builtDarkZh.document.includes("worker-src 'none'"))
  assert.ok(!builtDarkZh.document.includes('unsafe-eval'))
  assert.ok(!builtDarkZh.document.includes('document.write'))
  assert.ok(!builtDarkZh.document.includes('eval('))
  assert.ok(!builtDarkZh.document.includes('localStorage'))
  assert.ok(!builtDarkZh.document.includes('sessionStorage'))
  assert.ok(!builtDarkZh.document.includes('console.'))
  assert.ok(!/https?:\/\//i.test(builtDarkZh.document))

  const builtLightEn = buildGenUiWindow({
    html: '<svg viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>',
    state: {},
    theme: 'light',
    locale: 'en',
  })
  assert.match(builtLightEn.bridgeToken, HEX_64_RE)
  assert.notEqual(builtLightEn.bridgeToken, builtDarkZh.bridgeToken)
  assert.ok(builtLightEn.document.includes('<html lang="en" data-theme="light">'))
  assert.ok(builtLightEn.document.includes('Save & close'))
  assert.ok(builtLightEn.document.includes('Cancel'))
  assert.ok(builtLightEn.document.includes('--bg-app: #ffffff;'))
  assert.ok(builtLightEn.document.includes('--primary-foreground: #0a59cc;'))

  // 2. Adversarial HTML/state injection: raw tags, </script>, <!--, $$, $&, Unicode separators
  // must NEVER appear in the parent HTML template or break out of the structured JSON config.
  const hostileHtml =
    '<!-- </head> --></iframe></script><script>alert(1)</script><p>$$ $& $1 \u2028\u2029</p>'
  const builtHostile = buildGenUiWindow({
    html: hostileHtml,
    state: { note: '</script><!-- $$ $& \u2028\u2029' },
    theme: 'dark',
    locale: 'en',
  })
  assert.equal([...builtHostile.document.matchAll(/<iframe\b/g)].length, 1)
  assert.equal([...builtHostile.document.matchAll(/<script\b/g)].length, 1)
  assert.equal([...builtHostile.document.matchAll(/<\/script>/g)].length, 1)
  assert.ok(!builtHostile.document.includes('alert(1)</code>'))
  assert.ok(!builtHostile.document.includes('\u2028'))
  assert.ok(!builtHostile.document.includes('\u2029'))
  const hostileRuntime = bootParentShell(builtHostile.document)
  assert.match(hostileRuntime.cfg.childToken, HEX_64_RE)
  assert.notEqual(hostileRuntime.cfg.childToken, builtHostile.bridgeToken)
  // Bridge token must NEVER leak into the child srcdoc!
  assert.ok(!hostileRuntime.frameEl.srcdoc.includes(builtHostile.bridgeToken))
  assert.ok(!hostileRuntime.frameEl.srcdoc.includes('chrome.webview'))
  assert.ok(hostileRuntime.frameEl.srcdoc.includes(hostileRuntime.cfg.childToken))
  assert.ok(hostileRuntime.frameEl.srcdoc.includes('http-equiv="Content-Security-Policy"'))
  assert.ok(hostileRuntime.frameEl.srcdoc.includes('window.kettuGenUi = api'))
  assert.ok(hostileRuntime.frameEl.srcdoc.includes('--bg-surface'))
  assert.ok(hostileRuntime.frameEl.srcdoc.includes(hostileHtml))

  // 3. Invalid buildGenUiWindow inputs throw safe PreviewError without leaking raw content.
  const invalidBuilds = [
    null,
    { html: '', state: {}, theme: 'dark', locale: 'zh' },
    { html: '   ', state: {}, theme: 'dark', locale: 'zh' },
    {
      html: '<script src="https://evil.example/x.js"></script>',
      state: {},
      theme: 'dark',
      locale: 'zh',
    },
    { html: 'x'.repeat(256 * 1024 + 1), state: {}, theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: null, theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: [], theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: JSON.parse('{"__proto__":1}'), theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: { constructor: 'bad' }, theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: { bad: { nested: true } }, theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: { bad: Number.NaN }, theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: { bad: '\x00secret' }, theme: 'dark', locale: 'zh' },
    { html: '<div>ok</div>', state: {}, theme: 'sepia', locale: 'zh' },
    { html: '<div>ok</div>', state: {}, theme: 'dark', locale: 'fr' },
  ]
  for (const bad of invalidBuilds) {
    assert.throws(
      () => buildGenUiWindow(bad),
      (err) =>
        err instanceof Error && err.message === 'invalid_request' && err.code === 'invalid_request',
    )
  }

  // 4. Parent shell runtime: strict source/origin/channel/token/schema checks, draft caching,
  // save-and-return, cancel, submit, dismiss, and single terminal event guarantee.
  const rt = bootParentShell(builtDarkZh.document)
  assert.deepEqual(rt.addedWindowKeys(), [])
  assert.deepEqual(rt.forbiddenAccess, [])
  assert.equal(rt.posted.length, 0)

  const childToken = rt.cfg.childToken
  const bridgeToken = builtDarkZh.bridgeToken

  // Untrusted messages must all be rejected silently without posting to native bridge.
  rt.dispatchMessage({
    source: {}, // wrong window
    origin: 'null',
    dataJson: JSON.stringify({ channel: 'kettu-genui', token: childToken, type: 'dismiss' }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'https://evil.example', // non-opaque origin
    dataJson: JSON.stringify({ channel: 'kettu-genui', token: childToken, type: 'dismiss' }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: '', // wrong origin string
    dataJson: JSON.stringify({ channel: 'kettu-genui', token: childToken, type: 'dismiss' }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({ channel: 'wrong-channel', token: childToken, type: 'dismiss' }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({ channel: 'kettu-genui', token: bridgeToken, type: 'dismiss' }), // bridge token != child token
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: childToken,
      type: 'saveState',
      state: { __proto__: { polluted: true } },
    }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: `{"channel":"kettu-genui","token":${JSON.stringify(childToken)},"type":"saveState","state":{"__proto__":1}}`,
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: childToken,
      type: 'submit',
      action: '../evil',
      state: { count: 2 },
    }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: childToken,
      type: 'submit',
      action: 'ok',
      label: 'bad\nline',
      state: { count: 2 },
    }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: childToken,
      type: 'dismiss',
      extra: 'blocked',
    }),
  })
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: childToken,
      type: 'resize',
      height: 500,
    }),
  })
  assert.equal(rt.posted.length, 0)

  const inline = bootParentShell(
    buildGenUiWindow({
      html: '<div>test</div>',
      theme: 'light',
      locale: 'en',
      state: {},
      inline: true,
    }).document,
  )
  for (const height of ['300', 0, 0, 500, 99999]) {
    inline.dispatchMessage({
      dataJson: JSON.stringify({
        channel: 'kettu-genui',
        token: inline.cfg.childToken,
        type: 'resize',
        height,
      }),
    })
  }
  inline.clickCancel()
  for (const raw of inline.posted) assert.equal(JSON.parse(raw).token, inline.cfg.bridgeToken)
  assert.deepEqual(
    inline.posted.map((s) => JSON.parse(s).data),
    [
      { kind: 'resize', height: 212 },
      { kind: 'resize', height: 552 },
      { kind: 'resize', height: 732 },
      { kind: 'cancel' },
    ],
  )

  // Valid saveState ONLY caches draft in parent memory; does NOT post to bridge yet.
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: childToken,
      type: 'saveState',
      state: { count: 7, tags: ['x', 'y'] },
    }),
  })
  assert.equal(rt.posted.length, 0)
  assert.equal(rt.statusEl.getAttribute('data-tone'), 'draft')

  // Clicking trusted "Save & return" emits exact bridge envelope { token, data: { kind: 'save', state } }.
  rt.clickSave()
  assert.equal(rt.posted.length, 1)
  assert.equal(rt.saveBtn.disabled, true)
  assert.equal(rt.cancelBtn.disabled, true)
  const saveEnvelope = JSON.parse(rt.posted[0])
  assert.equal(saveEnvelope.token, bridgeToken)
  const parsedSave = parseGenUiWindowResult(saveEnvelope.data)
  assert.deepEqual(parsedSave, { kind: 'save', state: { count: 7, tags: ['x', 'y'] } })

  // Single terminal event: subsequent clicks and child messages are ignored.
  rt.clickCancel()
  rt.dispatchMessage({
    source: rt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({ channel: 'kettu-genui', token: childToken, type: 'dismiss' }),
  })
  assert.equal(rt.posted.length, 1)
  assert.deepEqual(rt.forbiddenAccess, [])

  // Cancel button path.
  const rtCancel = bootParentShell(builtLightEn.document)
  rtCancel.clickCancel()
  assert.equal(rtCancel.posted.length, 1)
  const cancelEnv = JSON.parse(rtCancel.posted[0])
  assert.equal(cancelEnv.token, builtLightEn.bridgeToken)
  assert.deepEqual(parseGenUiWindowResult(cancelEnv.data), { kind: 'cancel' })

  // Child submit path posts directly to native bridge without extra secondary confirmation.
  const rtSubmit = bootParentShell(builtLightEn.document)
  rtSubmit.dispatchMessage({
    source: rtSubmit.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: rtSubmit.cfg.childToken,
      type: 'submit',
      action: 'apply_plan',
      label: '  Apply plan  ',
      summary: 'Apply 3 replicas',
      state: { replicas: 3, active: true },
      payload: { region: 'jp-2' },
    }),
  })
  assert.equal(rtSubmit.posted.length, 1)
  const submitEnv = JSON.parse(rtSubmit.posted[0])
  assert.equal(submitEnv.token, builtLightEn.bridgeToken)
  assert.deepEqual(parseGenUiWindowResult(submitEnv.data), {
    kind: 'submit',
    action: 'apply_plan',
    label: 'Apply plan',
    summary: 'Apply 3 replicas',
    state: { replicas: 3, active: true },
    payload: { region: 'jp-2' },
  })

  // Child submit matching exact `buildGenUiBridgeScript` shape when opts are omitted (explicit undefined fields).
  const rtSubmitMinimal = bootParentShell(builtLightEn.document)
  rtSubmitMinimal.dispatchMessage({
    source: rtSubmitMinimal.childWindow,
    origin: 'null',
    dataJson: `{
      channel: 'kettu-genui',
      token: ${JSON.stringify(rtSubmitMinimal.cfg.childToken)},
      type: 'submit',
      action: 'confirm',
      label: undefined,
      summary: undefined,
      state: { ready: true },
      payload: undefined
    }`,
  })
  assert.equal(rtSubmitMinimal.posted.length, 1)
  const submitMinEnv = JSON.parse(rtSubmitMinimal.posted[0])
  assert.equal(submitMinEnv.token, builtLightEn.bridgeToken)
  assert.deepEqual(parseGenUiWindowResult(submitMinEnv.data), {
    kind: 'submit',
    action: 'confirm',
    state: { ready: true },
  })

  // Child dismiss path.
  const rtDismiss = bootParentShell(builtLightEn.document)
  rtDismiss.dispatchMessage({
    source: rtDismiss.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: rtDismiss.cfg.childToken,
      type: 'dismiss',
    }),
  })
  assert.equal(rtDismiss.posted.length, 1)
  const dismissEnv = JSON.parse(rtDismiss.posted[0])
  assert.equal(dismissEnv.token, builtLightEn.bridgeToken)
  assert.deepEqual(parseGenUiWindowResult(dismissEnv.data), { kind: 'dismiss' })

  // 5. Missing native bridge: displays safe localized error without touching globals/storage/URL/console/network.
  const rtNoBridgeZh = bootParentShell(builtDarkZh.document, { withBridge: false })
  assert.equal(rtNoBridgeZh.statusEl.getAttribute('data-tone'), 'error')
  assert.ok(rtNoBridgeZh.statusEl.textContent.includes('未检测到 Oinas 原生桥接'))
  rtNoBridgeZh.clickSave()
  rtNoBridgeZh.clickCancel()
  rtNoBridgeZh.dispatchMessage({
    source: rtNoBridgeZh.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: rtNoBridgeZh.cfg.childToken,
      type: 'submit',
      action: 'go',
      state: { count: 1 },
    }),
  })
  assert.equal(rtNoBridgeZh.posted.length, 0)
  assert.deepEqual(rtNoBridgeZh.addedWindowKeys(), [])
  assert.deepEqual(rtNoBridgeZh.forbiddenAccess, [])

  const rtNoBridgeEn = bootParentShell(builtLightEn.document, { withBridge: false })
  assert.equal(rtNoBridgeEn.statusEl.getAttribute('data-tone'), 'error')
  assert.ok(rtNoBridgeEn.statusEl.textContent.includes('Oinas native bridge is unavailable'))
  assert.deepEqual(rtNoBridgeEn.forbiddenAccess, [])

  // Bridge postMessage runtime exception stays visible and does not leak raw error text.
  const rtThrow = bootParentShell(builtLightEn.document, { withBridge: true, throwOnPost: true })
  rtThrow.clickCancel()
  assert.equal(rtThrow.statusEl.getAttribute('data-tone'), 'error')
  assert.ok(!rtThrow.statusEl.textContent.includes('native bridge boom'))
  assert.equal(rtThrow.cancelBtn.disabled, false)

  // 6. parseGenUiWindowResult strict contract tests (including review service answerHtml).
  assert.deepEqual(parseGenUiWindowResult({ kind: 'cancel' }), { kind: 'cancel' })
  assert.deepEqual(parseGenUiWindowResult({ kind: 'dismiss' }), { kind: 'dismiss' })
  assert.deepEqual(
    parseGenUiWindowResult({ kind: 'save', state: { ok: true, n: -0, arr: ['a'] } }),
    {
      kind: 'save',
      state: { ok: true, n: 0, arr: ['a'] },
    },
  )
  assert.deepEqual(
    parseGenUiWindowResult({
      kind: 'submit',
      action: 'confirm_v2',
      state: { mode: 'fast' },
    }),
    { kind: 'submit', action: 'confirm_v2', state: { mode: 'fast' } },
  )

  // Cloning defense: mutating the input object/array after parse does not mutate the returned value.
  const mutableArr = ['one']
  const mutableInput = { kind: 'save', state: { list: mutableArr } }
  const parsedClean = parseGenUiWindowResult(mutableInput)
  mutableArr.push('tampered')
  mutableInput.state.extra = 'tampered'
  assert.deepEqual(parsedClean, { kind: 'save', state: { list: ['one'] } })

  // Reject malformed, oversized, dangerous, or non-plain inputs cleanly (returns null, never throws).
  const circular = { kind: 'save' }
  circular.state = circular

  const getterTrap = {
    kind: 'save',
    get state() {
      return { a: 1 }
    },
  }

  const throwingProxy = new Proxy(
    {},
    {
      getOwnPropertyDescriptor() {
        throw new Error('trap')
      },
    },
  )

  const tooManyKeys = Object.fromEntries(Array.from({ length: 65 }, (_, i) => [`k${i}`, i]))
  const oversizedState = Object.fromEntries(
    Array.from({ length: 12 }, (_, i) => [`k${i}`, 'a'.repeat(3500)]),
  )

  const invalidResults = [
    null,
    undefined,
    'cancel',
    123,
    [],
    {},
    { kind: 'unknown' },
    { kind: 'cancel', extra: 1 },
    { kind: 'dismiss', state: {} },
    JSON.parse('{"kind":"cancel","__proto__":{"polluted":true}}'),
    { kind: 'save' },
    { kind: 'save', state: null },
    { kind: 'save', state: undefined },
    { kind: 'save', state: [] },
    { kind: 'save', state: {}, extra: true },
    JSON.parse('{"kind":"save","state":{"__proto__":1}}'),
    { kind: 'save', state: { constructor: 'x' } },
    { kind: 'save', state: { prototype: 'x' } },
    { kind: 'save', state: { '1bad': 1 } },
    { kind: 'save', state: { ok: { nested: 1 } } },
    { kind: 'save', state: { ok: Number.POSITIVE_INFINITY } },
    { kind: 'save', state: { ok: 'x'.repeat(4001) } },
    { kind: 'save', state: { ok: 'nul\x00byte' } },
    { kind: 'save', state: { ok: 'lone\ud800surrogate' } },
    { kind: 'save', state: { arr: Array.from({ length: 201 }, () => 'a') } },
    { kind: 'save', state: { arr: [1, 2] } },
    { kind: 'save', state: tooManyKeys },
    { kind: 'save', state: oversizedState },
    { kind: 'submit', action: 'ok' },
    { kind: 'submit', action: '', state: {} },
    { kind: 'submit', action: '__proto__', state: {} },
    { kind: 'submit', action: 'bad space', state: {} },
    { kind: 'submit', action: 'a'.repeat(65), state: {} },
    { kind: 'submit', action: 'ok', state: {}, label: '' },
    { kind: 'submit', action: 'ok', state: {}, label: '   ' },
    { kind: 'submit', action: 'ok', state: {}, label: 'a\nb' },
    { kind: 'submit', action: 'ok', state: {}, label: 'a'.repeat(161) },
    { kind: 'submit', action: 'ok', state: {}, label: null },
    { kind: 'submit', action: 'ok', state: {}, summary: '' },
    { kind: 'submit', action: 'ok', state: {}, summary: 'x\ry' },
    { kind: 'submit', action: 'ok', state: {}, summary: 'a'.repeat(301) },
    { kind: 'submit', action: 'ok', state: {}, payload: null },
    { kind: 'submit', action: 'ok', state: {}, payload: { bad: { nested: true } } },
    { kind: 'submit', action: 'ok', state: {}, unexpected: 1 },
    circular,
    getterTrap,
    throwingProxy,
  ]
  for (const bad of invalidResults) {
    assert.equal(parseGenUiWindowResult(bad), null)
  }

  // Review service answerHtml: parseGenUiWindowResult accepts cancel; answerHtml rejects it.
  const parsedForC = parseGenUiWindowResult({
    kind: 'submit',
    action: 'save_filters',
    label: 'Save filters',
    summary: '2 filters active',
    state: { filters: ['open', 'assigned'] },
    payload: { count: 2 },
  })
  assert.ok(parsedForC !== null && parsedForC.kind === 'submit')
  assert.deepEqual(
    {
      action: parsedForC.action,
      label: parsedForC.label,
      summary: parsedForC.summary,
      state: parsedForC.state,
      payload: parsedForC.payload,
    },
    {
      action: 'save_filters',
      label: 'Save filters',
      summary: '2 filters active',
      state: { filters: ['open', 'assigned'] },
      payload: { count: 2 },
    },
  )

  // Shell copy reflects direct return without a redundant GPUI secondary confirmation step.
  const zhDoc = buildGenUiWindow({
    html: '<div>hi</div>',
    state: {},
    theme: 'dark',
    locale: 'zh',
  }).document
  assert.ok(zhDoc.includes('直接回传'))
  assert.ok(!zhDoc.includes('需在原生界面确认'))
  const enDoc = buildGenUiWindow({
    html: '<div>hi</div>',
    state: {},
    theme: 'light',
    locale: 'en',
  }).document
  assert.ok(enDoc.includes('returns directly to Oinas'))
  assert.ok(!enDoc.includes('return to Oinas for confirmation'))

  // Settled read-only GenUI HTML window omits Save button, ignores child submit/dismiss/saveState,
  // and emits cancel on Close.
  const roBuilt = buildGenUiWindow({
    html: '<div>Settled card</div>',
    state: { count: 5 },
    theme: 'dark',
    locale: 'en',
    readOnly: true,
  })
  assert.ok(!roBuilt.document.includes('id="save-btn"'))
  assert.ok(roBuilt.document.includes('Read-only offline view'))
  const roRt = bootParentShell(roBuilt.document)
  assert.equal(roRt.cfg.readOnly, true)
  assert.equal(roRt.cfg.childToken, null)
  roRt.dispatchMessage({
    source: roRt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: roBuilt.bridgeToken,
      type: 'submit',
      action: 'forged',
      state: {},
    }),
  })
  roRt.dispatchMessage({
    source: roRt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: roBuilt.bridgeToken,
      type: 'dismiss',
    }),
  })
  assert.equal(roRt.posted.length, 0)
  roRt.clickCancel()
  assert.equal(roRt.posted.length, 1)
  assert.deepEqual(parseGenUiWindowResult(JSON.parse(roRt.posted[0]).data), { kind: 'cancel' })

  // Decision HTML preview window uses wrapDecisionSandboxedHtml, has no save-btn or kettuGenUi
  // submit bridge, rejects invalid HTML, and ignores all child messages.
  const decBuilt = buildDecisionPreviewWindow({
    html: '<main><h1>Option B</h1></main>',
    theme: 'light',
    locale: 'zh',
  })
  assert.ok(!decBuilt.document.includes('id="save-btn"'))
  assert.ok(decBuilt.document.includes('只读离线预览窗口'))
  const decRt = bootParentShell(decBuilt.document)
  assert.equal(decRt.cfg.readOnly, true)
  assert.equal(decRt.cfg.childToken, null)
  assert.ok(!decRt.cfg.srcDoc.includes('window.kettuGenUi'))
  decRt.dispatchMessage({
    source: decRt.childWindow,
    origin: 'null',
    dataJson: JSON.stringify({
      channel: 'kettu-genui',
      token: decBuilt.bridgeToken,
      type: 'dismiss',
    }),
  })
  assert.equal(decRt.posted.length, 0)
  decRt.clickCancel()
  assert.equal(decRt.posted.length, 1)
  assert.deepEqual(parseGenUiWindowResult(JSON.parse(decRt.posted[0]).data), { kind: 'cancel' })
  assert.throws(
    () =>
      buildDecisionPreviewWindow({
        html: '<script src="https://evil.example/x.js"></script>',
        theme: 'dark',
        locale: 'en',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: mod } = await runnerImport(
    path.join(import.meta.dirname, 'review-genui-window.ts'),
    opts,
  )
  verifyReviewGenUiWindow(
    mod.buildGenUiWindow,
    mod.parseGenUiWindowResult,
    mod.buildDecisionPreviewWindow,
  )
  console.log('Review GenUI window checks passed.')
}
