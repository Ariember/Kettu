// Run alone with `node native/desktop/preview/live-market-calls.test.mjs`.
// Uses only temporary profiles under os.tmpdir() and mock endpoints/launchers;
// never accesses the real network, real browser, or real user credentials.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readdir, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { URL } from 'node:url'

const { Headers, Response } = globalThis
const CANARY_TOKEN = 'secret-market-token-7741'
const CANARY_REFRESH = 'secret-refresh-token-8829'
const CANARY_RAW_ERR = 'raw-socket-leak-C:\\Users\\secret\\account.json'

function createMockHost() {
  const replies = new Map()
  const waiters = new Map()
  let throwing = false

  return {
    replies,
    setThrowing(next) {
      throwing = next
    },
    waitCall(callId) {
      const existing = replies.get(callId)?.[0]
      if (existing !== undefined) return Promise.resolve(existing)
      return new Promise((resolve) => {
        waiters.set(callId, resolve)
      })
    },
    host: {
      marketResult(callId, answer) {
        const serialized = JSON.stringify(answer)
        assert.equal(serialized.includes(CANARY_TOKEN), false, `Token leaked: ${serialized}`)
        assert.equal(serialized.includes(CANARY_REFRESH), false, `Refresh leaked: ${serialized}`)
        assert.equal(serialized.includes(CANARY_RAW_ERR), false, `Raw error leaked: ${serialized}`)
        if (throwing) throw new Error('disconnected host')
        const list = replies.get(callId) ?? []
        list.push(answer)
        replies.set(callId, list)
        const waiter = waiters.get(callId)
        if (waiter) {
          waiters.delete(callId)
          waiter(answer)
        }
      },
    },
  }
}

export async function verifyLiveMarketCalls({
  LiveMarketCalls,
  answerUnboundMarketCall,
  validateMarketBrowserUrl,
  AccountService,
}) {
  // 1. answerUnboundMarketCall handles host:market-call and tolerates Partial hosts.
  {
    const mock = createMockHost()
    assert.equal(
      answerUnboundMarketCall(mock.host, {
        type: 'host:market-call',
        callId: 1,
        call: { kind: 'directory' },
      }),
      true,
    )
    assert.equal(
      answerUnboundMarketCall(mock.host, {
        type: 'host:market-call',
        callId: 2,
        call: { kind: 'drop-tables' },
      }),
      true,
    )
    assert.equal(
      answerUnboundMarketCall(mock.host, {
        type: 'host:market-call',
        callId: Number.NaN,
        call: { kind: 'directory' },
      }),
      true,
    )
    assert.equal(
      answerUnboundMarketCall(
        {},
        { type: 'host:market-call', callId: 3, call: { kind: 'directory' } },
      ),
      true,
    )
    mock.setThrowing(true)
    assert.equal(
      answerUnboundMarketCall(mock.host, {
        type: 'host:market-call',
        callId: 4,
        call: { kind: 'directory' },
      }),
      true,
    )
    mock.setThrowing(false)
    assert.equal(
      answerUnboundMarketCall(mock.host, {
        type: 'host:browser-call',
        callId: 5,
        tool: 'browser_snapshot',
      }),
      false,
    )
    assert.equal(
      answerUnboundMarketCall(mock.host, {
        type: 'host:open-browser',
        callId: 6,
        url: 'https://linear.app/oauth/authorize',
      }),
      false,
    )
    assert.equal(mock.replies.get(1)?.[0]?.error?.code, 'unavailable')
    assert.equal(mock.replies.get(2)?.[0]?.error?.code, 'invalid')
    assert.equal(mock.replies.size, 2)
  }

  // 2. Unbound LiveMarketCalls performs zero I/O, refuses calls, and leaves non-market calls alone.
  {
    const mock = createMockHost()
    const opened = []
    let accountCalls = 0
    const calls = new LiveMarketCalls({
      openExternal: async (url) => {
        opened.push(url)
      },
    })
    assert.equal(
      calls.handle(mock.host, { type: 'host:browser-call', callId: 10, tool: 'browser_snapshot' }),
      false,
    )
    assert.equal(
      calls.handle(mock.host, {
        type: 'host:open-browser',
        callId: 11,
        url: 'https://linear.app/oauth/authorize',
      }),
      false,
    )
    assert.equal(
      calls.handle(mock.host, {
        type: 'host:market-call',
        callId: 12,
        call: { kind: 'directory' },
      }),
      true,
    )
    assert.equal(mock.replies.get(12)?.[0]?.error?.code, 'unavailable')
    assert.equal(await calls.openBrowser('https://linear.app/oauth/authorize'), false)
    assert.equal(opened.length, 0)

    // bindAccount itself must not invoke the getter or perform any I/O.
    calls.bindAccount(() => {
      accountCalls++
      throw new Error('should not be called during bindAccount')
    })
    assert.equal(accountCalls, 0)
    await calls.close()
  }

  // 3. URL validation and openBrowser gating (https public + strict loopback only).
  {
    const allowed = [
      'https://linear.app/oauth/authorize?client_id=abc&state=123',
      'https://accounts.example.com:8443/oauth/authorize',
      'http://127.0.0.1:8787/oauth/authorize?state=1',
      'http://localhost:3000/oauth/authorize',
      'http://[::1]:8787/oauth/authorize',
      'https://127.0.0.1:8443/oauth/authorize',
      'https://localhost:8443/oauth/authorize',
      'https://[::1]:8443/oauth/authorize',
    ]
    for (const url of allowed) {
      assert.ok(validateMarketBrowserUrl(url), `Expected valid OAuth URL: ${url}`)
    }

    const rejected = [
      '',
      null,
      123,
      `https://linear.app/oauth?x=${'a'.repeat(17_000)}`,
      'http://linear.app/oauth/authorize',
      'http://example.com/oauth',
      'http://192.168.1.10:8080/oauth',
      'https://192.168.1.10/oauth',
      'https://10.0.0.5/oauth',
      'https://172.16.0.5/oauth',
      'https://169.254.169.254/latest/meta-data/',
      'https://100.64.0.1/oauth',
      'http://0.0.0.0:8080/oauth',
      'https://0.0.0.0/oauth',
      'http://[::]:8080/oauth',
      'https://[fc00::1]/oauth',
      'https://[fe80::1]/oauth',
      'http://127.1:8080/oauth',
      'http://0177.0.0.1:8080/oauth',
      'http://[::ffff:127.0.0.1]:8080/oauth',
      'http://sub.localhost:8080/oauth',
      'https://sub.localhost/oauth',
      'https://intranet/oauth',
      'https://intranet./oauth',
      'https://svc.local/oauth',
      'https://api.internal/oauth',
      'https://user:pass@linear.app/oauth',
      'https://user@linear.app/oauth',
      'https://@linear.app/oauth',
      'http://user@127.0.0.1:8080/oauth',
      'https://linear.app\\@evil.com/oauth',
      'https://linear.app/oauth --flag',
      'https://linear.app/oauth\r\nfoo',
      'http://127.0.0.1:0/oauth',
      'javascript:alert(1)',
      'file:///C:/Windows/System32/calc.exe',
      'data:text/html,<h1>hi</h1>',
      'ftp://example.com/file',
    ]
    for (const url of rejected) {
      assert.equal(validateMarketBrowserUrl(url), null, `Expected rejected URL: ${String(url)}`)
    }

    const opened = []
    let browserAllowed = true
    let failLaunch = false
    let accountClosed = false
    const calls = new LiveMarketCalls({
      canOpenBrowser: () => browserAllowed,
      openExternal: async (url) => {
        if (failLaunch) throw new Error(`${CANARY_RAW_ERR} ${url}`)
        opened.push(url)
      },
    })
    calls.bindAccount(() => ({
      cloudEnabled: () => false,
      isClosed: () => accountClosed,
      marketFetch: () => Promise.reject(new Error('unused')),
      withAccessToken: () => Promise.reject(new Error('unused')),
    }))

    assert.equal(await calls.openBrowser('https://linear.app/oauth/authorize?state=ok'), true)
    assert.equal(await calls.openBrowser('http://127.0.0.1:8787/oauth/authorize'), true)
    assert.deepEqual(opened, [
      'https://linear.app/oauth/authorize?state=ok',
      'http://127.0.0.1:8787/oauth/authorize',
    ])

    // Reject invalid URL, disabled toggle, closed account, and launcher error safely.
    assert.equal(await calls.openBrowser('http://linear.app/oauth/authorize'), false)
    browserAllowed = false
    assert.equal(await calls.openBrowser('https://linear.app/oauth/authorize'), false)
    browserAllowed = true
    accountClosed = true
    assert.equal(await calls.openBrowser('https://linear.app/oauth/authorize'), false)
    accountClosed = false
    failLaunch = true
    assert.equal(await calls.openBrowser('https://linear.app/oauth/authorize'), false)
    assert.equal(opened.length, 2)
    await calls.close()
    assert.equal(await calls.openBrowser('https://linear.app/oauth/authorize'), false)
  }

  // 4. End-to-end integration with real AccountService (mock API + temp profile, zero real network).
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-market-calls-test-'))
  const profile = path.join(root, 'Kettu GPUI Dev')
  const instances = []
  try {
    await mkdir(profile)
    let cloud = false
    let catalog = false
    let tokenSeq = 0
    let currentAccess = `${CANARY_TOKEN}-1`
    let expireNextToken = false
    let offlineMarket = false
    let refreshCount = 0
    const requests = []
    let marketGate = null

    class FixtureAccountService extends AccountService {
      async openBrowser() {
        throw new Error('openBrowser must not be invoked by market-call tests')
      }

      async request(url, init) {
        const parsed = new URL(url)
        const auth = new Headers(init.headers).get('authorization')
        requests.push({ pathname: parsed.pathname, search: parsed.search, auth })

        if (parsed.pathname === '/api/oauth/token') {
          refreshCount++
          currentAccess = `${CANARY_TOKEN}-${++tokenSeq}`
          return Response.json({
            access_token: currentAccess,
            refresh_token: CANARY_REFRESH,
            expires_in: 3600,
          })
        }
        if (parsed.pathname === '/api/v1/me') {
          return Response.json({
            account: { id: 'acc_1', email: 'dev@example.test', name: 'Dev' },
            subscription: { status: 'active' },
            plan: { id: 'plan_1', name: 'Team', maxDevices: 4, storageBytes: 4096 },
            usage: { devices: 1, storageBytes: 0 },
            points: { balance: 0 },
          })
        }
        if (parsed.pathname.startsWith('/api/v1/marketplace/')) {
          if (marketGate) {
            const gate = marketGate
            marketGate = null
            gate.entered.resolve()
            await gate.resume.promise
          }
          if (offlineMarket) {
            throw new Error(`ECONNREFUSED Bearer ${CANARY_TOKEN} ${CANARY_RAW_ERR}`)
          }
          if (parsed.pathname === '/api/v1/marketplace/directory') {
            return Response.json({ items: [], next: null })
          }
          if (parsed.pathname === '/api/v1/marketplace/mine') {
            if (expireNextToken && auth === `Bearer ${currentAccess}`) {
              expireNextToken = false
              return Response.json(
                { error: 'unauthorized', message: `Expired Bearer ${CANARY_TOKEN}` },
                { status: 401 },
              )
            }
            if (auth !== `Bearer ${currentAccess}`) {
              return Response.json(
                { error: 'unauthorized', message: 'Unauthorized' },
                { status: 401 },
              )
            }
            return Response.json({
              publisher: { handle: 'devpub', since: '2026-01-01T00:00:00Z' },
              listings: [],
              storage: { bytes: 0, limit: 1024 },
            })
          }
        }
        throw new Error(`Unexpected request: ${parsed.pathname}`)
      }
    }

    const ctx = {
      profile,
      locale: () => 'en',
      cloud: () => cloud,
      marketplaceCatalog: () => cloud || catalog,
      emit() {},
      port: {
        async request() {
          return []
        },
      },
    }

    let accountSingleton = null
    let ensureCalls = 0
    const ensureAccount = () => {
      ensureCalls++
      if (!accountSingleton) {
        accountSingleton = new FixtureAccountService(ctx)
        instances.push(accountSingleton)
      }
      return accountSingleton
    }

    const mock = createMockHost()
    const marketCalls = new LiveMarketCalls({
      openExternal: async () => {},
    })
    marketCalls.bindAccount(ensureAccount)
    assert.equal(ensureCalls, 0, 'bindAccount must not instantiate AccountService')
    assert.deepEqual(await readdir(profile), [])

    // 4a. Invalid call settles synchronously without instantiating AccountService.
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 100,
      call: Object.create({ kind: 'directory' }),
    })
    assert.equal((await mock.waitCall(100)).error.code, 'invalid')
    assert.equal(ensureCalls, 0)

    // 4b. Cloud OFF: public and private calls both return signed_out with 0 network/disk I/O.
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 101,
      call: { kind: 'directory' },
    })
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 102,
      call: { kind: 'mine' },
    })
    assert.equal((await mock.waitCall(101)).error.code, 'signed_out')
    assert.equal((await mock.waitCall(102)).error.code, 'signed_out')
    assert.equal(requests.length, 0)
    assert.deepEqual(await readdir(profile), [])

    // Local mode may opt into the public catalog without an account or an account store.
    catalog = true
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 201,
      call: { kind: 'directory' },
    })
    marketCalls.handle(mock.host, { type: 'host:market-call', callId: 202, call: { kind: 'mine' } })
    assert.deepEqual(await mock.waitCall(201), { result: { items: [], next: null } })
    assert.equal((await mock.waitCall(202)).error.code, 'signed_out')
    assert.deepEqual(
      requests.map(({ pathname, auth }) => [pathname, auth]),
      [['/api/v1/marketplace/directory', null]],
    )
    assert.deepEqual(await readdir(profile), [])
    catalog = false
    requests.length = 0

    // 4c. Cloud ON + signed out: public directory works anonymously, private mine returns signed_out.
    cloud = true
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 103,
      call: { kind: 'directory', sort: 'popular' },
    })
    const anonDir = await mock.waitCall(103)
    assert.deepEqual(anonDir, { result: { items: [], next: null } })
    assert.equal(requests.length, 1)
    assert.equal(requests[0].pathname, '/api/v1/marketplace/directory')
    assert.equal(requests[0].auth, null)

    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 104,
      call: { kind: 'mine' },
    })
    assert.equal((await mock.waitCall(104)).error.code, 'signed_out')
    assert.equal(requests.length, 1)

    // External URL on icon call is refused without network request.
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 105,
      call: { kind: 'icon', url: 'https://evil.example/icon.png' },
    })
    assert.equal((await mock.waitCall(105)).error.code, 'invalid')
    assert.equal(requests.length, 1)

    // 4d. Seed a stored account record in the temp profile (no real socket/login) and run
    // authenticated + 401 refresh calls through the shared AccountService instance.
    await accountSingleton.close()
    accountSingleton = null
    const remoteDir = path.join(profile, 'remote')
    await mkdir(remoteDir, { recursive: true })
    await writeFile(
      path.join(remoteDir, 'account.json'),
      JSON.stringify({
        version: 1,
        profile: { id: 'acc_1', email: 'dev@example.test', name: 'Dev', avatarUrl: null },
        subscription: 'active',
        token: CANARY_REFRESH,
        encrypted: false,
        plainText: true,
      }),
      'utf8',
    )

    requests.length = 0
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 106,
      call: { kind: 'mine' },
    })
    const authedMine = await mock.waitCall(106)
    assert.equal(authedMine.result.publisher.handle, 'devpub')
    assert.equal(requests.at(-1).auth, `Bearer ${currentAccess}`)
    assert.equal(refreshCount, 1)

    // 401 refreshes token once and retries automatically.
    expireNextToken = true
    const beforeRefresh = refreshCount
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 107,
      call: { kind: 'mine' },
    })
    const refreshedMine = await mock.waitCall(107)
    assert.equal(refreshedMine.result.publisher.handle, 'devpub')
    assert.equal(refreshCount, beforeRefresh + 1)

    // 4e. Offline network failure returns sanitized network error without leaking raw exception/token.
    offlineMarket = true
    marketCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 108,
      call: { kind: 'mine' },
    })
    const offlineAnswer = await mock.waitCall(108)
    assert.deepEqual(offlineAnswer, {
      error: {
        code: 'network',
        status: null,
        message: 'Marketplace service is unreachable.',
      },
    })
    offlineMarket = false

    // Offline refresh failure (AccountNetworkError) -> sanitized network error without leaking raw details.
    const offlineRefreshCalls = new LiveMarketCalls()
    offlineRefreshCalls.bindAccount(() => ({
      cloudEnabled: () => true,
      isClosed: () => false,
      marketFetch: () => Promise.reject(new Error('unused')),
      withAccessToken: () => {
        const err = new Error(`refresh failed ${CANARY_RAW_ERR} Bearer ${CANARY_TOKEN}`)
        err.name = 'AccountNetworkError'
        return Promise.reject(err)
      },
    }))
    offlineRefreshCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 109,
      call: { kind: 'mine' },
    })
    const offlineRefreshAnswer = await mock.waitCall(109)
    assert.deepEqual(offlineRefreshAnswer, {
      error: {
        code: 'network',
        status: null,
        message: 'Marketplace service is unreachable.',
      },
    })
    await offlineRefreshCalls.close()

    // 4f. In-flight market call & openBrowser settle exact-once and abort cleanly on close().
    let browserAborted = false
    const browserGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    const closingCalls = new LiveMarketCalls({
      openExternal: async (_url, signal) => {
        signal.addEventListener('abort', () => {
          browserAborted = true
        })
        browserGate.entered.resolve()
        await browserGate.resume.promise
        if (signal.aborted) throw new Error('aborted')
      },
    })
    closingCalls.bindAccount(ensureAccount)
    const callGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    marketGate = callGate
    closingCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 110,
      call: { kind: 'directory' },
    })
    const opening = closingCalls.openBrowser('https://linear.app/oauth/authorize')
    await Promise.all([callGate.entered.promise, browserGate.entered.promise])
    const closing = closingCalls.close()
    assert.equal(mock.replies.get(110)?.length, 1)
    assert.equal(mock.replies.get(110)?.[0]?.error?.code, 'unavailable')
    assert.equal(browserAborted, true)
    callGate.resume.resolve()
    browserGate.resume.resolve()
    await closing
    assert.equal(await opening, false)
    assert.equal(mock.replies.get(110)?.length, 1, 'callId must settle exact-once across close')

    // Post-close handle settles unavailable immediately without touching account.
    closingCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 111,
      call: { kind: 'directory' },
    })
    assert.equal(mock.replies.get(111)?.[0]?.error?.code, 'unavailable')

    // 4g. Symlinked account directory is refused without leaking paths or secrets.
    const redirected = path.join(root, 'redirected')
    await mkdir(redirected)
    await symlink(
      path.join(profile, 'remote'),
      path.join(redirected, 'remote'),
      process.platform === 'win32' ? 'junction' : 'dir',
    )
    const symlinkAccount = new FixtureAccountService({ ...ctx, profile: redirected })
    instances.push(symlinkAccount)
    const symlinkCalls = new LiveMarketCalls()
    symlinkCalls.bindAccount(() => symlinkAccount)
    symlinkCalls.handle(mock.host, {
      type: 'host:market-call',
      callId: 112,
      call: { kind: 'mine' },
    })
    const symlinkAnswer = await mock.waitCall(112)
    assert.equal(symlinkAnswer.error.code, 'signed_out')

    await marketCalls.close()
    await symlinkCalls.close()
  } finally {
    for (const instance of instances) await instance.close()
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const [{ module: marketMod }, { module: accountMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-market-calls.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'live-account.ts'), {
      resolve,
      logLevel: 'silent',
    }),
  ])
  await verifyLiveMarketCalls({
    LiveMarketCalls: marketMod.LiveMarketCalls,
    answerUnboundMarketCall: marketMod.answerUnboundMarketCall,
    validateMarketBrowserUrl: marketMod.validateMarketBrowserUrl,
    AccountService: accountMod.AccountService,
  })
  console.log('Live market calls checks passed.')
}
